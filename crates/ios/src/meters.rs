//! What an app holds and costs on iOS (decisions D719 to D722, D1150, D1151): out of the Mac's process list for a
//! Simulator, and out of the device's instruments service for an iPhone or iPad.

use std::sync::LazyLock;
use std::time::{Duration, Instant};

use idevice::ReadWrite;
use idevice::services::dvt::device_info::DeviceInfoClient;
use idevice::services::dvt::message::AuxValue;
use idevice::services::dvt::remote_server::RemoteServerClient;
use idevice::services::installation_proxy::InstallationProxyClient;
use phonedriver_core::device::Result;
use phonedriver_core::drain::{self, Counted};
use phonedriver_core::error::Error;
use phonedriver_core::perf;

use crate::transport::{self, Tunnel};

pub(crate) const NO_FRAMES_SIMULATOR: &str = "the iOS Simulator keeps no frame times per app";
pub(crate) const NO_FRAMES_DEVICE: &str =
    "an iPhone's or iPad's instruments give no frame times per app";
const NO_LOCKS: &str = "iOS has no wake locks to read";
/// The instruments' energy gauge gives an impact level at each read, not what was used between two (D1151).
const NO_POWER: &str = "no power figure per app is read on iOS";

/// What an app's running processes hold and have used.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Used {
    /// The app's own process; `None` when only an extension of it runs.
    pub main: Option<u32>,
    pub cpu_ms: u64,
    pub memory_kb: u64,
    /// The share of one core the processes use, in percent (over the read on a device, `ps %cpu` on a Simulator).
    pub cpu_percent: Option<f32>,
    pub threads: Option<u32>,
    /// Bytes read from and written to storage since the processes began.
    pub disk_read: Option<u64>,
    pub disk_written: Option<u64>,
}

/// What one read of the instruments asks for: how many of the monitor's samples must list the app (two give a CPU
/// share over the time between them), and whether the screen's frame rate is read too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Want {
    pub samples: usize,
    pub screen: bool,
}

impl Want {
    /// Memory and the counters that only grow: one sample.
    pub const COUNTERS: Want = Want {
        samples: 1,
        screen: false,
    };
    /// What `perf` shows: a CPU share and the screen's frame rate. The read before an action (`reset`) gives only
    /// the memory a sample compares, so it is not slowed by them.
    pub fn perf(reset: bool) -> Want {
        match reset {
            true => Want::COUNTERS,
            false => Want {
                samples: 2,
                screen: true,
            },
        }
    }
}

/// One read: what the app's processes hold, `None` when none runs, and the screen's frames per second where they
/// were read.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Measured {
    pub used: Option<Used>,
    pub screen_fps: Option<u32>,
}

/// Milliseconds of a clock that only goes forward, for the time between two readings.
pub(crate) fn up_ms() -> u64 {
    static BEGAN: LazyLock<Instant> = LazyLock::new(Instant::now);
    u64::try_from(BEGAN.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// What the app whose bundle is at `bundle`, on a Simulator of this Mac, holds and has used.
pub(crate) async fn on_this_mac(bundle: &str) -> Result<Option<Used>> {
    let ps = tokio::process::Command::new("ps")
        .env("LC_ALL", "C")
        .args(["-axo", "pid=,rss=,time=,%cpu=,command="])
        .output()
        .await
        .map_err(|e| Error::Transport {
            detail: format!("cannot run ps: {e}"),
        })?;
    Ok(in_ps(&String::from_utf8_lossy(&ps.stdout), bundle))
}

pub(crate) fn perf_reading(
    measured: Measured,
    why: &'static str,
    simulator: bool,
) -> perf::Reading {
    let used = measured.used;
    perf::Reading {
        memory_kb: used.map(|u| u.memory_kb),
        emulator: simulator,
        frames_unread: Some(why),
        cpu_percent: used
            .and_then(|u| u.cpu_percent)
            .map(|p| p.max(0.0).round() as u32),
        threads: used.and_then(|u| u.threads),
        screen_fps: measured.screen_fps,
        ..perf::Reading::default()
    }
}

pub(crate) fn drain_reading(used: Option<Used>, up_ms: u64, simulator: bool) -> drain::Reading {
    drain::Reading {
        counted: Counted::Process(used.and_then(|u| u.main)),
        up_ms,
        cpu_ms: used.map(|u| u.cpu_ms),
        locks_unread: Some(NO_LOCKS),
        power_unread: Some(NO_POWER),
        emulator: simulator,
        memory_kb: used.map(|u| u.memory_kb),
        disk_read: used.and_then(|u| u.disk_read),
        disk_written: used.and_then(|u| u.disk_written),
        ..drain::Reading::default()
    }
}

/// The processes of the app whose bundle is at `bundle`, from the Mac's `ps -axo pid=,rss=,time=,%cpu=,command=`;
/// `None` when none runs.
pub(crate) fn in_ps(ps: &str, bundle: &str) -> Option<Used> {
    let inside = format!("{}/", bundle.trim());
    let rows = ps.lines().filter_map(|line| {
        let (pid, line) = column(line)?;
        let (rss, line) = column(line)?;
        let (time, line) = column(line)?;
        let (share, command) = column(line)?;
        let program = command.strip_prefix(&inside)?;
        let own = !["PlugIns/", "Extensions/", "Watch/"]
            .iter()
            .any(|dir| program.starts_with(dir));
        Some(Used {
            main: own.then(|| pid.parse().ok()).flatten(),
            cpu_ms: cpu_ms(time)?,
            memory_kb: rss.parse().ok()?,
            cpu_percent: share.parse().ok(),
            ..Used::default()
        })
    });
    rows.reduce(add)
}

fn column(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_start();
    let end = line.find(char::is_whitespace)?;
    Some((&line[..end], line[end..].trim_start()))
}

/// `ps` writes a CPU time as `minutes:seconds.hundredths`, with hours before it on some systems.
fn cpu_ms(time: &str) -> Option<u64> {
    let seconds = time.split(':').try_fold(0.0, |total, part| {
        Some(total * 60.0 + part.parse::<f64>().ok()?)
    })?;
    Some((seconds * 1000.0_f64).round() as u64)
}

fn both<T: std::ops::Add<Output = T>>(a: Option<T>, b: Option<T>) -> Option<T> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a + b),
        (a, b) => a.or(b),
    }
}

fn add(a: Used, b: Used) -> Used {
    Used {
        main: a.main.or(b.main),
        cpu_ms: a.cpu_ms + b.cpu_ms,
        memory_kb: a.memory_kb + b.memory_kb,
        cpu_percent: both(a.cpu_percent, b.cpu_percent),
        threads: both(a.threads, b.threads),
        disk_read: both(a.disk_read, b.disk_read),
        disk_written: both(a.disk_written, b.disk_written),
    }
}

/// The processes of the app installed at `path` among the device's running ones, each with the path of its program:
/// its own, whose program is `path/executable`, and every other one inside the bundle.
pub(crate) fn processes_of(
    running: &[(u32, String)],
    path: &str,
    executable: &str,
) -> (Option<u32>, Vec<u32>) {
    let public = |p: &'_ str| p.strip_prefix("/private").unwrap_or(p).to_string();
    let inside = format!("{}/", public(path));
    let mut main = None;
    let mut all = Vec::new();
    for (pid, program) in running {
        if let Some(rest) = public(program).strip_prefix(&inside) {
            all.push(*pid);
            if rest == executable {
                main = Some(*pid);
            }
        }
    }
    (main, all)
}

/// Where a row of the instruments' process monitor holds each value: a row lists the values of the attributes asked
/// for, in their order. The footprint and the CPU times are needed; the rest are read where the device offers them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Columns {
    footprint: usize,
    user: usize,
    system: usize,
    usage: Option<usize>,
    threads: Option<usize>,
    read: Option<usize>,
    written: Option<usize>,
}

/// `physFootprint` is what Xcode's memory gauge shows; a device that does not offer it is read by its resident size.
pub(crate) fn columns(attributes: &[String]) -> Option<Columns> {
    let at = |name: &str| attributes.iter().position(|a| a == name);
    Some(Columns {
        footprint: at("physFootprint").or_else(|| at("memResidentSize"))?,
        user: at("cpuTotalUser")?,
        system: at("cpuTotalSystem")?,
        usage: at("cpuUsage"),
        threads: at("threadCount"),
        read: at("diskBytesRead"),
        written: at("diskBytesWritten"),
    })
}

fn whole(v: &plist::Value) -> Option<u64> {
    match v {
        plist::Value::Integer(i) => i.as_unsigned(),
        plist::Value::Real(r) if *r >= 0.0 && r.is_finite() => Some(*r as u64),
        _ => None,
    }
}

fn real(v: &plist::Value) -> Option<f64> {
    match v {
        plist::Value::Real(r) if r.is_finite() => Some(*r),
        plist::Value::Integer(i) => i.as_signed().map(|i| i as f64),
        _ => None,
    }
}

/// What the process monitor's rows say of `pids`, `main` among them: the footprint, the CPU times in nanoseconds and
/// whatever else the device offers, added up. A process whose row lacks a needed value is left out.
pub(crate) fn in_rows(
    rows: &plist::Dictionary,
    columns: Columns,
    main: Option<u32>,
    pids: &[u32],
) -> Option<Used> {
    let one = |pid: &u32| {
        let row = rows.get(&pid.to_string())?.as_array()?;
        let number = |at: usize| row.get(at).and_then(whole);
        let optional = |at: Option<usize>| at.and_then(number);
        Some(Used {
            main: Some(*pid).filter(|p| main == Some(*p)),
            cpu_ms: (number(columns.user)? + number(columns.system)?) / 1_000_000,
            memory_kb: number(columns.footprint)? / 1024,
            cpu_percent: columns
                .usage
                .and_then(|at| row.get(at).and_then(real))
                .map(|p| p as f32),
            threads: optional(columns.threads).and_then(|n| u32::try_from(n).ok()),
            disk_read: optional(columns.read),
            disk_written: optional(columns.written),
        })
    };
    pids.iter().filter_map(one).reduce(add)
}

/// The process rows in one message of the monitor, which pushes a list of rows of several kinds. idevice's
/// `SysmontapClient` hands back the first row it knows of each message and drops the others, so a process list behind
/// the machine's own figures never reached it (iPhone, iOS 27.0.1: 12 samples, none with processes).
pub(crate) fn process_rows(message: &plist::Value) -> Option<&plist::Dictionary> {
    let rows = match message {
        plist::Value::Array(rows) => rows.as_slice(),
        one => std::slice::from_ref(one),
    };
    rows.iter()
        .find_map(|row| row.as_dictionary()?.get("Processes")?.as_dictionary())
}

/// The CPU share between two samples of the same processes, from their CPU times, where the monitor gave none: the
/// first sample's `cpuUsage` covers the time before the monitor began and is not used.
fn share(first: (u64, Used), last: (u64, Used)) -> Option<f32> {
    let elapsed = last.0.checked_sub(first.0).filter(|ms| *ms > 0)?;
    if first.1.main != last.1.main {
        return None;
    }
    let spent = last.1.cpu_ms.checked_sub(first.1.cpu_ms)?;
    Some(spent as f32 * 100.0 / elapsed as f32)
}

/// The app's figures from the samples that listed it, each with when it arrived (`up_ms`): the last one, with a CPU
/// share over the time between the first and the last where the monitor's own share is missing or stands alone.
pub(crate) fn settled(samples: &[(u64, Used)]) -> Option<Used> {
    let (first, last) = (*samples.first()?, *samples.last()?);
    let mut used = last.1;
    if samples.len() < 2 {
        used.cpu_percent = None;
    } else if used.cpu_percent.is_none() {
        used.cpu_percent = share(first, last);
    }
    Some(used)
}

/// Reads the monitor's messages until `wanted` of them list the app's processes, at most `SAMPLES` messages. `next`
/// gives the next message's data, `None` for one that carries none. A monitor that never lists them fails the read:
/// the processes were found running a moment before.
pub(crate) async fn sampled(
    mut next: impl AsyncFnMut() -> Result<Option<plist::Value>>,
    columns: Columns,
    main: Option<u32>,
    pids: &[u32],
    wanted: usize,
    bundle: &str,
) -> Result<Used> {
    let mut seen: Vec<(u64, Used)> = Vec::new();
    let mut lists = 0;
    for _ in 0..SAMPLES {
        let message = next().await?;
        let Some(rows) = message.as_ref().and_then(process_rows) else {
            continue;
        };
        lists += 1;
        if let Some(used) = in_rows(rows, columns, main, pids) {
            seen.push((up_ms(), used));
            if seen.len() >= wanted.max(1) {
                break;
            }
        }
    }
    settled(&seen).ok_or_else(|| Error::Transport {
        detail: format!(
            "the device's process monitor gave no footprint and CPU time of {bundle} in {SAMPLES} messages, {lists} of them with a process list"
        ),
    })
}

/// Frames per second the whole screen drew, from one message of the graphics service; `None` for a message that is
/// not one of its samples.
pub(crate) fn screen_fps(message: &plist::Value) -> Option<u32> {
    let rows = match message {
        plist::Value::Array(rows) => rows.as_slice(),
        one => std::slice::from_ref(one),
    };
    rows.iter().find_map(|row| {
        let fps = real(row.as_dictionary()?.get("CoreAnimationFramesPerSecond")?)?;
        (fps >= 0.0).then(|| fps.round() as u32)
    })
}

const MONITOR: &str = "com.apple.instruments.server.services.sysmontap";

/// The monitor's settings: every sample holds each process's values of `processes`, in their order.
fn settings(processes: Vec<String>, machine: Vec<String>) -> plist::Value {
    let words =
        |all: Vec<String>| plist::Value::Array(all.into_iter().map(plist::Value::String).collect());
    let number = |n: u64| plist::Value::Integer(n.into());
    let mut set = plist::Dictionary::new();
    set.insert("ur".into(), number(SAMPLE_MS));
    set.insert("bm".into(), number(0));
    set.insert("procAttrs".into(), words(processes));
    set.insert("sysAttrs".into(), words(machine));
    set.insert("cpuUsage".into(), plist::Value::Boolean(true));
    set.insert("physFootprint".into(), plist::Value::Boolean(true));
    set.insert("sampleInterval".into(), number(SAMPLE_MS * 1_000_000));
    plist::Value::Dictionary(set)
}

/// How many samples of the process monitor are read before it is taken not to list the app.
const SAMPLES: usize = 12;
const SAMPLE_MS: u64 = 500;
/// The graphics service sends its first sample one interval after it starts; a read that waits longer goes on without
/// the screen's rate rather than hold the call.
const SCREEN_WITHIN: Duration = Duration::from_millis(2_000);

/// What the app `bundle` of an iPhone or iPad holds and has used, asked of its instruments service through `tunnel`;
/// `used` is `None` when no process of it runs. The work runs on a blocking thread under `Handle::block_on` because
/// rustc cannot prove the `Send` bound of idevice's `RsdService` futures for the daemon's `async_trait` caller.
pub(crate) async fn on_device(
    tunnel: Tunnel,
    udid: &str,
    bundle: &str,
    want: Want,
) -> Result<Measured> {
    let (udid, bundle) = (udid.to_string(), bundle.to_string());
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        handle.block_on(transport::answered_within(
            transport::ANSWER_WITHIN,
            &udid,
            ask(tunnel, &bundle, want),
        ))
    })
    .await
    .map_err(|e| Error::Transport {
        detail: format!("the instruments read failed: {e}"),
    })?
}

/// A failed instruments read fails the call that asked and nothing else: the session's own connections are other
/// ones, so it is not reported as the device being gone.
fn failed(step: &'static str) -> impl Fn(idevice::IdeviceError) -> Error {
    move |e| Error::Transport {
        detail: format!("the device's instruments could not be read ({step}): {e}"),
    }
}

async fn ask(mut tunnel: Tunnel, bundle: &str, want: Want) -> Result<Measured> {
    let unnamed = |what: &str| Error::Transport {
        detail: format!("the device did not name {what} of {bundle}"),
    };
    let Tunnel { adapter, rsd } = &mut tunnel;
    let found = transport::rsd_client::<InstallationProxyClient>(adapter, rsd)
        .await
        .map_err(failed("opening the app list"))?
        .get_apps(None, Some(vec![bundle.to_string()]))
        .await
        .map_err(failed("listing the app"))?;
    let app = found.get(bundle).and_then(|a| a.as_dictionary());
    let named = |key: &str| app.and_then(|a| a.get(key)).and_then(|v| v.as_string());
    let path = named("Path").ok_or_else(|| unnamed("the folder"))?;
    let executable = named("CFBundleExecutable").ok_or_else(|| unnamed("the program"))?;

    let mut instruments =
        transport::rsd_client::<RemoteServerClient<Box<dyn ReadWrite>>>(adapter, rsd)
            .await
            .map_err(failed("opening the instruments service"))?;
    let mut about = DeviceInfoClient::new(&mut instruments)
        .await
        .map_err(failed("opening the process list"))?;
    let processes = about
        .sysmon_process_attributes()
        .await
        .map_err(failed("listing the monitor's process attributes"))?;
    let machine = about
        .sysmon_system_attributes()
        .await
        .map_err(failed("listing the monitor's system attributes"))?;
    let held = columns(&processes).ok_or_else(|| Error::Transport {
        detail: "the device's process monitor offers no footprint or CPU time".to_string(),
    })?;
    let running: Vec<(u32, String)> = about
        .running_processes()
        .await
        .map_err(failed("listing the processes"))?
        .into_iter()
        .map(|p| (p.pid, p.real_app_name))
        .collect();
    let (main, pids) = processes_of(&running, path, executable);
    if pids.is_empty() {
        return Ok(Measured::default());
    }
    let mut monitor = instruments
        .make_channel(MONITOR)
        .await
        .map_err(failed("opening the process monitor"))?;
    let set = AuxValue::archived_value(settings(processes, machine));
    monitor
        .call_method(Some("setConfig:"), Some(vec![set]), false)
        .await
        .map_err(failed("setting up the process monitor"))?;
    monitor
        .call_method(Some("start"), None, false)
        .await
        .map_err(failed("starting the process monitor"))?;
    let used = sampled(
        async || {
            let message = monitor
                .read_message()
                .await
                .map_err(failed("reading the process monitor"))?;
            Ok(message.data)
        },
        held,
        main,
        &pids,
        want.samples,
        bundle,
    )
    .await;
    let _ = monitor.call_method(Some("stop"), None, false).await;
    let used = used?;
    let screen_fps = match want.screen {
        true => screen(&mut instruments).await,
        false => None,
    };
    Ok(Measured {
        used: Some(used),
        screen_fps,
    })
}

const GRAPHICS: &str = "com.apple.instruments.server.services.graphics.opengl";

/// The screen's frames per second from the graphics service's first sample; `None` where the device has no such
/// service, sends no sample in time, or sends one without the rate. idevice's `GraphicsClient` reads a sample without
/// the rate as 0 fps, so the messages are read here. Sampling is stopped on every way out.
async fn screen(instruments: &mut RemoteServerClient<Box<dyn ReadWrite>>) -> Option<u32> {
    let mut graphics = instruments.make_channel(GRAPHICS).await.ok()?;
    let interval = AuxValue::Double(SAMPLE_MS as f64 / 1000.0);
    let started = graphics
        .call_method(
            Some("startSamplingAtTimeInterval:"),
            Some(vec![interval]),
            false,
        )
        .await;
    let fps = match started {
        Ok(()) => tokio::time::timeout(SCREEN_WITHIN, async {
            for _ in 0..SAMPLES {
                let message = graphics.read_message().await.ok()?;
                if let Some(fps) = message.data.as_ref().and_then(screen_fps) {
                    return Some(fps);
                }
            }
            None
        })
        .await
        .ok()
        .flatten(),
        Err(_) => None,
    };
    let _ = graphics
        .call_method(Some("stopSampling"), None, false)
        .await;
    fps
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(n: u64) -> plist::Value {
        plist::Value::Integer(n.into())
    }

    #[test]
    fn a_simulator_apps_processes_are_added_up_and_its_own_one_is_named() {
        let ps = "  501  40960   0:00.05  12.5 /x/Application/A1/Testbed.app/Testbed -tab perf
  502  10240   1:02.50   0.5 /x/Application/A1/Testbed.app/PlugIns/Share.appex/Share
  503  99999   9:00.00  99.0 /x/Application/B2/Other.app/Other /x/Application/A1/Testbed.app/Testbed
";
        assert_eq!(
            in_ps(ps, "/x/Application/A1/Testbed.app\n"),
            Some(Used {
                main: Some(501),
                cpu_ms: 62_550,
                memory_kb: 51_200,
                cpu_percent: Some(13.0),
                ..Used::default()
            })
        );
        assert_eq!(in_ps(ps, "/x/Application/C3/Testbed.app"), None);
        assert_eq!(
            in_ps("7 100 123:00.00 0.0 /a/My App.app/My App", "/a/My App.app"),
            Some(Used {
                main: Some(7),
                cpu_ms: 7_380_000,
                memory_kb: 100,
                cpu_percent: Some(0.0),
                ..Used::default()
            })
        );
    }

    #[test]
    fn a_devices_app_is_found_by_the_path_it_is_installed_at() {
        let running = [
            (
                11,
                "/var/containers/Bundle/Application/AA/Testbed.app/Testbed".to_string(),
            ),
            (
                12,
                "/private/var/containers/Bundle/Application/AA/Testbed.app/PlugIns/S.appex/S"
                    .to_string(),
            ),
            (
                13,
                "/var/containers/Bundle/Application/BB/Testbed.app/Testbed".to_string(),
            ),
            (14, "/usr/libexec/thing".to_string()),
        ];
        let path = "/private/var/containers/Bundle/Application/AA/Testbed.app";
        assert_eq!(
            processes_of(&running, path, "Testbed"),
            (Some(11), vec![11, 12])
        );
        assert_eq!(
            processes_of(&running[1..], path, "Testbed"),
            (None, vec![12])
        );
        assert_eq!(processes_of(&running[2..], path, "Testbed"), (None, vec![]));
    }

    const ATTRIBUTES: [&str; 9] = [
        "pid",
        "name",
        "physFootprint",
        "cpuTotalUser",
        "cpuTotalSystem",
        "cpuUsage",
        "threadCount",
        "diskBytesRead",
        "diskBytesWritten",
    ];

    fn attributes(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    /// A row as the monitor sends it: the values of `ATTRIBUTES` in their order, `cpuUsage` as a real.
    fn row(pid: u64, bytes: u64, user: u64, system: u64, usage: f64, threads: u64) -> plist::Value {
        plist::Value::Array(vec![
            number(pid),
            plist::Value::String("x".into()),
            number(bytes),
            number(user),
            number(system),
            plist::Value::Real(usage),
            number(threads),
            number(pid * 1_000),
            number(pid * 100),
        ])
    }

    fn processes(rows: &[(u64, plist::Value)]) -> plist::Value {
        let mut held = plist::Dictionary::new();
        for (pid, row) in rows {
            held.insert(pid.to_string(), row.clone());
        }
        let mut message = plist::Dictionary::new();
        message.insert("Processes".into(), plist::Value::Dictionary(held));
        plist::Value::Array(vec![
            plist::Value::Dictionary(plist::Dictionary::from_iter([(
                "SystemCPUUsage".to_string(),
                plist::Value::Boolean(true),
            )])),
            plist::Value::Dictionary(message),
        ])
    }

    #[test]
    fn the_monitors_rows_give_footprint_cpu_threads_and_disk_of_the_apps_processes() {
        let held = columns(&attributes(&ATTRIBUTES)).expect("every column");
        let mut rows = plist::Dictionary::new();
        rows.insert(
            "11".into(),
            row(11, 41_943_040, 1_500_000_000, 250_000_000, 31.5, 18),
        );
        rows.insert("12".into(), row(12, 10_485_760, 1_000_000, 0, 2.0, 3));
        rows.insert("14".into(), row(14, 999_999_999, 9, 9, 90.0, 99));
        assert_eq!(
            in_rows(&rows, held, Some(11), &[11, 12]),
            Some(Used {
                main: Some(11),
                cpu_ms: 1_751,
                memory_kb: 51_200,
                cpu_percent: Some(33.5),
                threads: Some(21),
                disk_read: Some(23_000),
                disk_written: Some(2_300),
            })
        );
        assert_eq!(
            in_rows(&rows, held, Some(15), &[15]),
            None,
            "a process the monitor does not list"
        );
    }

    #[test]
    fn a_monitor_without_the_optional_columns_still_gives_footprint_and_cpu_time() {
        assert_eq!(
            columns(&attributes(&ATTRIBUTES[..4])),
            None,
            "no system time offered"
        );
        let resident = attributes(&["pid", "memResidentSize", "cpuTotalUser", "cpuTotalSystem"]);
        let held = columns(&resident).expect("the resident size stands in for the footprint");
        let mut rows = plist::Dictionary::new();
        rows.insert(
            "7".into(),
            plist::Value::Array(vec![
                number(7),
                number(2_097_152),
                number(4_000_000),
                number(0),
            ]),
        );
        rows.insert(
            "8".into(),
            plist::Value::Array(vec![number(8), plist::Value::String("?".into())]),
        );
        assert_eq!(
            in_rows(&rows, held, Some(7), &[7, 8]),
            Some(Used {
                main: Some(7),
                cpu_ms: 4,
                memory_kb: 2_048,
                ..Used::default()
            }),
            "a row that lacks values is left out, and nothing optional is made up"
        );
    }

    #[test]
    fn the_process_rows_are_found_behind_the_rows_of_other_kinds_in_a_message() {
        let row = |key: &str| {
            let mut held = plist::Dictionary::new();
            held.insert("11".into(), plist::Value::Boolean(true));
            let mut row = plist::Dictionary::new();
            row.insert(key.into(), plist::Value::Dictionary(held));
            plist::Value::Dictionary(row)
        };
        let message = plist::Value::Array(vec![row("SystemCPUUsage"), row("Processes")]);
        assert!(process_rows(&message).is_some_and(|r| r.contains_key("11")));
        assert!(
            process_rows(&row("Processes")).is_some(),
            "a message of one row"
        );
        assert!(process_rows(&plist::Value::Array(vec![row("System")])).is_none());
        assert!(process_rows(&plist::Value::String("ack".into())).is_none());
    }

    #[test]
    fn two_samples_give_a_cpu_share_over_the_time_between_them_where_the_monitor_gives_none() {
        let at = |cpu_ms, main| Used {
            main,
            cpu_ms,
            memory_kb: 1,
            ..Used::default()
        };
        assert_eq!(
            settled(&[(1_000, at(200, Some(7))), (1_500, at(450, Some(7)))])
                .unwrap()
                .cpu_percent,
            Some(50.0)
        );
        assert_eq!(
            settled(&[(1_000, at(200, Some(7))), (1_500, at(450, Some(8)))])
                .unwrap()
                .cpu_percent,
            None,
            "the app started again between the samples"
        );
        let own = Used {
            cpu_percent: Some(12.0),
            ..at(450, Some(7))
        };
        assert_eq!(
            settled(&[(1_000, at(200, Some(7))), (1_500, own)])
                .unwrap()
                .cpu_percent,
            Some(12.0),
            "the monitor's own share of the last sample"
        );
        assert_eq!(
            settled(&[(1_000, own)]).unwrap().cpu_percent,
            None,
            "a first sample's share covers the time before the monitor began"
        );
        assert_eq!(settled(&[]), None);
    }

    fn mock(
        messages: Vec<Option<plist::Value>>,
    ) -> impl AsyncFnMut() -> Result<Option<plist::Value>> {
        let mut messages = std::collections::VecDeque::from(messages);
        async move || match messages.pop_front() {
            Some(m) => Ok(m),
            None => Err(Error::Transport {
                detail: "the mock monitor has no more messages".into(),
            }),
        }
    }

    #[tokio::test]
    async fn the_monitor_is_read_until_enough_samples_list_the_app_and_its_figures_are_the_last() {
        let held = columns(&attributes(&ATTRIBUTES)).unwrap();
        let first = processes(&[(11, row(11, 1_048_576, 100_000_000, 0, 0.0, 9))]);
        let second = processes(&[(11, row(11, 2_097_152, 300_000_000, 0, 40.0, 12))]);
        let other = processes(&[(99, row(99, 1, 1, 1, 1.0, 1))]);
        let used = sampled(
            mock(vec![None, Some(other), Some(first.clone()), Some(second)]),
            held,
            Some(11),
            &[11],
            2,
            "dev.x",
        )
        .await
        .unwrap();
        assert_eq!(
            (used.memory_kb, used.cpu_ms, used.cpu_percent, used.threads),
            (2_048, 300, Some(40.0), Some(12))
        );
        let once = sampled(mock(vec![Some(first)]), held, Some(11), &[11], 1, "dev.x")
            .await
            .unwrap();
        assert_eq!((once.memory_kb, once.cpu_percent), (1_024, None));
    }

    #[tokio::test]
    async fn a_monitor_that_never_lists_the_app_or_breaks_fails_the_read_instead_of_waiting() {
        let held = columns(&attributes(&ATTRIBUTES)).unwrap();
        let other = processes(&[(99, row(99, 1, 1, 1, 1.0, 1))]);
        let e = sampled(
            mock(vec![Some(other); SAMPLES + 3]),
            held,
            Some(11),
            &[11],
            2,
            "dev.x",
        )
        .await
        .unwrap_err();
        assert!(
            e.to_string().contains(&format!(
                "in {SAMPLES} messages, {SAMPLES} of them with a process list"
            )),
            "{e}"
        );
        let e = sampled(mock(vec![]), held, Some(11), &[11], 1, "dev.x")
            .await
            .unwrap_err();
        assert!(e.to_string().contains("no more messages"), "{e}");
    }

    #[test]
    fn the_screens_rate_is_read_from_a_graphics_sample_and_never_made_up() {
        let sample = |fps: plist::Value| {
            plist::Value::Dictionary(plist::Dictionary::from_iter([
                ("XRVideoCardRunTimeStamp".to_string(), number(123)),
                ("CoreAnimationFramesPerSecond".to_string(), fps),
            ]))
        };
        assert_eq!(screen_fps(&sample(plist::Value::Real(59.6))), Some(60));
        assert_eq!(screen_fps(&sample(number(0))), Some(0), "a still screen");
        assert_eq!(
            screen_fps(&plist::Value::Array(vec![
                plist::Value::String("x".into()),
                sample(number(120))
            ])),
            Some(120)
        );
        let without = plist::Value::Dictionary(plist::Dictionary::from_iter([(
            "XRVideoCardRunTimeStamp".to_string(),
            number(1),
        )]));
        assert_eq!(
            screen_fps(&without),
            None,
            "a sample without the rate is not 0 fps"
        );
        assert_eq!(screen_fps(&sample(plist::Value::Real(-1.0))), None);
        assert_eq!(screen_fps(&plist::Value::String("ack".into())), None);
    }

    /// A Simulator's app, read through this Mac's `ps` as `perf` reads it: `PHONEDRIVER_LIVE_SIM` names a booted
    /// Simulator on which Settings runs.
    #[tokio::test]
    #[ignore = "needs a booted Simulator with Settings running (PHONEDRIVER_LIVE_SIM)"]
    async fn a_simulator_apps_memory_and_cpu_share_are_read_from_this_macs_ps() {
        let udid = std::env::var("PHONEDRIVER_LIVE_SIM").expect("PHONEDRIVER_LIVE_SIM");
        let bundle =
            crate::simulator::simctl(&["get_app_container", &udid, "com.apple.Preferences", "app"])
                .await
                .unwrap();
        let used = on_this_mac(&bundle).await.unwrap().expect("Settings runs");
        let reading = perf_reading(
            Measured {
                used: Some(used),
                screen_fps: None,
            },
            NO_FRAMES_SIMULATOR,
            true,
        );
        eprintln!("live {bundle}: {used:?} -> {reading:?}");
        assert!(used.main.is_some() && used.memory_kb > 1024, "{used:?}");
        assert!(reading.cpu_percent.is_some() && reading.memory_kb.is_some());
        assert_eq!(reading.frames_unread, Some(NO_FRAMES_SIMULATOR));
    }

    #[test]
    fn a_reading_of_ios_carries_what_it_holds_and_says_what_it_does_not() {
        let used = Used {
            main: Some(11),
            cpu_ms: 9,
            memory_kb: 2048,
            cpu_percent: Some(33.5),
            threads: Some(21),
            disk_read: Some(5),
            disk_written: Some(6),
        };
        let measured = Measured {
            used: Some(used),
            screen_fps: Some(60),
        };
        let p = perf_reading(measured, NO_FRAMES_DEVICE, false);
        assert_eq!(
            (p.memory_kb, p.frames, p.frames_unread),
            (Some(2048), 0, Some(NO_FRAMES_DEVICE))
        );
        assert_eq!(
            (p.cpu_percent, p.threads, p.screen_fps),
            (Some(34), Some(21), Some(60))
        );
        let gone = perf_reading(Measured::default(), NO_FRAMES_DEVICE, false);
        assert_eq!(
            (gone.memory_kb, gone.cpu_percent, gone.screen_fps),
            (None, None, None)
        );
        let d = drain_reading(Some(used), 500, true);
        assert_eq!(d.counted, Counted::Process(Some(11)));
        assert_eq!(
            (d.cpu_ms, d.power_mah, d.locks_unread.is_some()),
            (Some(9), None, true)
        );
        assert_eq!(
            (d.memory_kb, d.disk_read, d.disk_written),
            (Some(2048), Some(5), Some(6))
        );
        assert_eq!(drain_reading(None, 500, true).cpu_ms, None);
    }
}
