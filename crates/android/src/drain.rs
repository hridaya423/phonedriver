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

#[cfg(test)]
mod tests {
    use super::*;

    const POWER_DUMP: &str = "POWER MANAGER (dumpsys power)

Wake Locks: size=2
  PARTIAL_WAKE_LOCK              'jobs:drain' ACQ=-1m3s129ms (uid=10234 pid=5319 ws=null)
  PARTIAL_WAKE_LOCK              'WindowManager' ACQ=-5s (uid=1000 pid=900 ws=null)
";

    const CHECKIN_DUMP: &str = "9,0,l,bt,0,37853545,5349300,41322909,8818664,1796198855591,35550645,3046397,3500,3412000,3412000,0
9,1000,l,pwi,uid,41.2,1,0,0
9,10234,l,cpu,2000,400,0
9,10234,l,pwi,uid,0.0412,1,0,0
9,10235,l,cpu,1,1,0
";

    #[test]
    fn the_uid_comes_from_the_package_dump() {
        assert_eq!(uid_of("  appId=10234\n  gids=[3003]"), Some(10234));
        assert_eq!(uid_of("nothing"), None);
        assert_eq!(
            uid_of(
                "    uid=10240 gids=[] type=0 prot=signature\n  Package [a.b] (7f14aff):\n    userId=10240\n"
            ),
            Some(10240),
            "Android 13 says userId where Android 14 says appId"
        );
    }

    #[test]
    fn a_held_time_is_read_in_every_unit_the_power_service_prints() {
        assert_eq!(held_ms("-1m3s129ms"), Some(63_129));
        assert_eq!(held_ms("-5s"), Some(5_000));
        assert_eq!(held_ms("-2h3m"), Some(7_380_000));
        assert_eq!(held_ms("+0"), None);
    }

    #[test]
    fn only_the_apps_own_wake_locks_cpu_time_and_estimate_are_taken() {
        let out = format!("123456.78\n{POWER}\n{POWER_DUMP}{CHECKIN}\n{CHECKIN_DUMP}");
        let r = parse(&out, 10234, false);
        assert_eq!(r.up_ms, 123_456_780);
        assert_eq!(
            r.wake_locks,
            [WakeLock {
                tag: "jobs:drain".into(),
                held_ms: Some(63_129)
            }]
        );
        assert_eq!(r.cpu_ms, Some(2_400));
        assert_eq!(r.power_mah, Some(0.0412));
        assert_eq!(r.on_battery_ms, Some(37_853_545));
        let other = parse(&out, 1000, false);
        assert_eq!(other.wake_locks[0].tag, "WindowManager");
    }
}
