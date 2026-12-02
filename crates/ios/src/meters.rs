//! What an app holds and costs on iOS (decisions D719 to D722): out of the Mac's process list for a Simulator, and
//! out of the device's instruments service for an iPhone or iPad.

use std::sync::LazyLock;
use std::time::Instant;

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
const NO_POWER: &str = "no power figure per app is read on iOS";

/// What an app's running processes hold and have used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Used {
    /// The app's own process; `None` when only an extension of it runs.
    pub main: Option<u32>,
    pub cpu_ms: u64,
    pub memory_kb: u64,
}

/// Milliseconds of a clock that only goes forward, for the time between two readings.
pub(crate) fn up_ms() -> u64 {
    static BEGAN: LazyLock<Instant> = LazyLock::new(Instant::now);
    u64::try_from(BEGAN.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// What the app whose bundle is at `bundle`, on a Simulator of this Mac, holds and has used.
pub(crate) async fn on_this_mac(bundle: &str) -> Result<Option<Used>> {
    let ps = tokio::process::Command::new("ps")
        .args(["-axo", "pid=,rss=,time=,command="])
        .output()
        .await
        .map_err(|e| Error::Transport {
            detail: format!("cannot run ps: {e}"),
        })?;
    Ok(in_ps(&String::from_utf8_lossy(&ps.stdout), bundle))
}

pub(crate) fn perf_reading(
    used: Option<Used>,
    why: &'static str,
    simulator: bool,
) -> perf::Reading {
    perf::Reading {
        memory_kb: used.map(|u| u.memory_kb),
        emulator: simulator,
        frames_unread: Some(why),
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
        ..drain::Reading::default()
    }
}

/// The processes of the app whose bundle is at `bundle`, from the Mac's `ps -axo pid=,rss=,time=,command=`; `None`
/// when none runs.
pub(crate) fn in_ps(ps: &str, bundle: &str) -> Option<Used> {
    let inside = format!("{}/", bundle.trim());
    let rows = ps.lines().filter_map(|line| {
        let (pid, line) = column(line)?;
        let (rss, line) = column(line)?;
        let (time, command) = column(line)?;
        let program = command.strip_prefix(&inside)?;
        let own = !["PlugIns/", "Extensions/", "Watch/"]
            .iter()
            .any(|dir| program.starts_with(dir));
        Some(Used {
            main: own.then(|| pid.parse().ok()).flatten(),
            cpu_ms: cpu_ms(time)?,
            memory_kb: rss.parse().ok()?,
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

fn add(a: Used, b: Used) -> Used {
    Used {
        main: a.main.or(b.main),
        cpu_ms: a.cpu_ms + b.cpu_ms,
        memory_kb: a.memory_kb + b.memory_kb,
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

/// Where a row of the instruments' process monitor holds the footprint and the CPU times: a row lists the values of
/// the attributes asked for, in their order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Columns {
    footprint: usize,
    user: usize,
    system: usize,
}

pub(crate) fn columns(attributes: &[String]) -> Option<Columns> {
    let at = |name: &str| attributes.iter().position(|a| a == name);
    Some(Columns {
        footprint: at("physFootprint")?,
        user: at("cpuTotalUser")?,
        system: at("cpuTotalSystem")?,
    })
}

/// What the process monitor's rows say of `pids`, `main` among them: the footprint in bytes and the CPU times in
/// nanoseconds, added up.
pub(crate) fn in_rows(
    rows: &plist::Dictionary,
    columns: Columns,
    main: Option<u32>,
    pids: &[u32],
) -> Option<Used> {
    let one = |pid: &u32| {
        let row = rows.get(&pid.to_string())?.as_array()?;
        let number = |at: usize| row.get(at)?.as_unsigned_integer();
        Some((
            *pid,
            number(columns.footprint)?,
            number(columns.user)? + number(columns.system)?,
        ))
    };
    let found: Vec<(u32, u64, u64)> = pids.iter().filter_map(one).collect();
    if found.is_empty() {
        return None;
    }
    Some(Used {
        main: main.filter(|m| found.iter().any(|(pid, ..)| pid == m)),
        cpu_ms: found.iter().map(|(.., ns)| ns).sum::<u64>() / 1_000_000,
        memory_kb: found.iter().map(|(_, bytes, _)| bytes).sum::<u64>() / 1024,
    })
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

/// What the app `bundle` of an iPhone or iPad holds and has used, asked of its instruments service through `tunnel`;
/// `None` when no process of it runs. The work runs on a blocking thread under `Handle::block_on` because rustc cannot
/// prove the `Send` bound of idevice's `RsdService` futures for the daemon's `async_trait` caller.
pub(crate) async fn on_device(tunnel: Tunnel, udid: &str, bundle: &str) -> Result<Option<Used>> {
    let (udid, bundle) = (udid.to_string(), bundle.to_string());
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        handle.block_on(transport::answered_within(
            transport::ANSWER_WITHIN,
            &udid,
            ask(tunnel, &bundle),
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

async fn ask(mut tunnel: Tunnel, bundle: &str) -> Result<Option<Used>> {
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
        return Ok(None);
    }
    drop(about);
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
    let mut lists = 0;
    for _ in 0..SAMPLES {
        let message = monitor
            .read_message()
            .await
            .map_err(failed("reading the process monitor"))?;
        let Some(rows) = message.data.as_ref().and_then(process_rows) else {
            continue;
        };
        if let Some(used) = in_rows(rows, held, main, &pids) {
            let _ = monitor.call_method(Some("stop"), None, false).await;
            return Ok(Some(used));
        }
        lists += 1;
    }
    Err(Error::Transport {
        detail: format!(
            "the device's process monitor gave no footprint and CPU time of {bundle} in {SAMPLES} messages, {lists} of them with a process list"
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_simulator_apps_processes_are_added_up_and_its_own_one_is_named() {
        let ps = "  501  40960   0:00.05 /x/Application/A1/Testbed.app/Testbed -tab perf
  502  10240   1:02.50 /x/Application/A1/Testbed.app/PlugIns/Share.appex/Share
  503  99999   9:00.00 /x/Application/B2/Other.app/Other /x/Application/A1/Testbed.app/Testbed
";
        assert_eq!(
            in_ps(ps, "/x/Application/A1/Testbed.app\n"),
            Some(Used {
                main: Some(501),
                cpu_ms: 62_550,
                memory_kb: 51_200
            })
        );
        assert_eq!(in_ps(ps, "/x/Application/C3/Testbed.app"), None);
        assert_eq!(
            in_ps("7 100 123:00.00 /a/My App.app/My App", "/a/My App.app"),
            Some(Used {
                main: Some(7),
                cpu_ms: 7_380_000,
                memory_kb: 100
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

    #[test]
    fn the_monitors_rows_give_the_footprint_and_the_cpu_time_of_the_apps_processes() {
        let attributes = [
            "pid",
            "name",
            "physFootprint",
            "cpuTotalUser",
            "cpuTotalSystem",
        ]
        .map(str::to_string);
        let held = columns(&attributes).expect("every column");
        assert_eq!(columns(&attributes[..4]), None, "no system time offered");
        let row = |pid: u64, bytes: u64, user: u64, system: u64| {
            let number = |n: u64| plist::Value::Integer(n.into());
            plist::Value::Array(vec![
                number(pid),
                plist::Value::String("x".into()),
                number(bytes),
                number(user),
                number(system),
            ])
        };
        let mut rows = plist::Dictionary::new();
        rows.insert("11".into(), row(11, 41_943_040, 1_500_000_000, 250_000_000));
        rows.insert("12".into(), row(12, 10_485_760, 1_000_000, 0));
        rows.insert("14".into(), row(14, 999_999_999, 9, 9));
        assert_eq!(
            in_rows(&rows, held, Some(11), &[11, 12]),
            Some(Used {
                main: Some(11),
                cpu_ms: 1_751,
                memory_kb: 51_200
            })
        );
        assert_eq!(
            in_rows(&rows, held, Some(15), &[15]),
            None,
            "a process the monitor does not list"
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
    fn a_reading_of_ios_says_what_it_does_not_hold() {
        let used = Some(Used {
            main: Some(11),
            cpu_ms: 9,
            memory_kb: 2048,
        });
        let p = perf_reading(used, NO_FRAMES_DEVICE, false);
        assert_eq!(
            (p.memory_kb, p.frames, p.frames_unread),
            (Some(2048), 0, Some(NO_FRAMES_DEVICE))
        );
        let d = drain_reading(used, 500, true);
        assert_eq!(d.counted, Counted::Process(Some(11)));
        assert_eq!(
            (d.cpu_ms, d.power_mah, d.locks_unread.is_some()),
            (Some(9), None, true)
        );
        assert_eq!(drain_reading(None, 500, true).cpu_ms, None);
    }
}
