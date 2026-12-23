//! An app's battery counters out of `dumpsys power` and `dumpsys batterystats --checkin` (decision D451).

use phonedriver_core::drain::{Counted, Reading, WakeLock};

const POWER: &str = "--- phonedriver power";
const CHECKIN: &str = "--- phonedriver checkin";

/// The shell command that prints the device's uptime, the power service's wake locks and the checkin form of the
/// battery statistics, each after a mark. The app's uid is not known to it: [`parse`] picks the app's lines.
pub const COMMAND: &str = "cut -d' ' -f1 /proc/uptime; echo '--- phonedriver power'; dumpsys power; echo '--- phonedriver checkin'; dumpsys batterystats --checkin";

/// The numeric user id of a package, from the line `appId=10234` of `dumpsys package`, `userId=10234` on Android 13.
pub fn uid_of(package_dump: &str) -> Option<u32> {
    package_dump.lines().find_map(|l| {
        let l = l.trim();
        let rest = l
            .strip_prefix("appId=")
            .or_else(|| l.strip_prefix("userId="))?;
        rest.split(|c: char| !c.is_ascii_digit())
            .next()?
            .parse()
            .ok()
    })
}

/// `1m3s129ms` and `-5s` as milliseconds: how long a wake lock has been held.
fn held_ms(acq: &str) -> Option<u64> {
    let text = acq.trim().trim_start_matches('-');
    let mut total = 0u64;
    let mut number = String::new();
    let mut unit = String::new();
    let mut any = false;
    let flush = |number: &mut String, unit: &mut String, total: &mut u64| -> Option<()> {
        if number.is_empty() {
            return Some(());
        }
        let n: u64 = number.parse().ok()?;
        *total += match unit.as_str() {
            "d" => n * 86_400_000,
            "h" => n * 3_600_000,
            "m" => n * 60_000,
            "s" => n * 1000,
            "ms" => n,
            _ => return None,
        };
        number.clear();
        unit.clear();
        Some(())
    };
    for c in text.chars() {
        if c.is_ascii_digit() {
            if !unit.is_empty() {
                flush(&mut number, &mut unit, &mut total)?;
            }
            number.push(c);
            any = true;
        } else {
            unit.push(c);
        }
    }
    flush(&mut number, &mut unit, &mut total)?;
    any.then_some(total)
}

/// The wake locks `uid` holds, from the power service's dump: lines such as
/// `PARTIAL_WAKE_LOCK              'jobs:drain' ACQ=-1m3s129ms (uid=10234 pid=5319 ws=null)`.
fn wake_locks(power: &str, uid: u32) -> Vec<WakeLock> {
    let mark = format!("uid={uid} ");
    let mark_end = format!("uid={uid})");
    power
        .lines()
        .filter(|l| l.contains("WAKE_LOCK") && (l.contains(&mark) || l.contains(&mark_end)))
        .filter_map(|l| {
            let start = l.find('\'')? + 1;
            let end = l[start..].find('\'')? + start;
            let held = l
                .split("ACQ=")
                .nth(1)
                .and_then(|r| r.split_whitespace().next())
                .and_then(held_ms);
            Some(WakeLock {
                tag: l[start..end].to_string(),
                held_ms: held,
            })
        })
        .collect()
}

/// The app's CPU time and power estimate from the checkin form: `9,<uid>,l,cpu,<user ms>,<system ms>,<power>` and
/// `9,<uid>,l,pwi,uid,<mAh>,...`.
fn checkin(text: &str, uid: u32) -> (Option<u64>, Option<f64>) {
    let mut cpu = None;
    let mut power = None;
    for line in text.lines() {
        let f: Vec<&str> = line.trim().split(',').collect();
        if f.len() < 6 || f[1] != uid.to_string() {
            continue;
        }
        if f[3] == "cpu" {
            let user: u64 = f[4].parse().unwrap_or(0);
            let system: u64 = f[5].parse().unwrap_or(0);
            cpu = Some(cpu.unwrap_or(0) + user + system);
        } else if f[3] == "pwi" && f[4] == "uid" {
            power = f[5].parse().ok();
        }
    }
    (cpu, power)
}

/// The device's time on its battery, from `9,0,l,bt,<starts>,<battery realtime ms>,...` of the checkin form.
fn on_battery(text: &str) -> Option<u64> {
    text.lines().find_map(|l| {
        l.trim()
            .strip_prefix("9,0,l,bt,")?
            .split(',')
            .nth(1)?
            .parse()
            .ok()
    })
}

/// The reading in the output of [`COMMAND`] for the app whose user id is `uid`.
pub fn parse(output: &str, uid: u32, emulator: bool) -> Reading {
    let (head, rest) = output.split_once(POWER).unwrap_or((output, ""));
    let (power, checkin_text) = rest.split_once(CHECKIN).unwrap_or((rest, ""));
    let (cpu_ms, power_mah) = checkin(checkin_text, uid);
    Reading {
        counted: Counted::User(uid),
        up_ms: head
            .trim()
            .parse::<f64>()
            .map(|s| (s * 1000.0) as u64)
            .unwrap_or(0),
        wake_locks: wake_locks(power, uid),
        cpu_ms,
        power_mah,
        on_battery_ms: on_battery(checkin_text),
        emulator,
        ..Reading::default()
    }
}
