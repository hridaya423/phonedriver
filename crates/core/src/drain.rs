//! What an app costs a battery, from two readings of the device's own counters (decisions D449 to D451). An
//! emulator has no battery: its wake locks and CPU time are real, its power estimate is not, and it is left out.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// A wake lock the app's uid holds now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WakeLock {
    pub tag: String,
    /// How long it has been held, when the device says.
    pub held_ms: Option<u64>,
}

/// Whose CPU time a reading holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Counted {
    /// An Android user id: the device adds up the time of every process the app has had.
    User(u32),
    /// The app's running process, where the device counts by process; `None` when the app is not running.
    Process(Option<u32>),
}

impl Default for Counted {
    fn default() -> Self {
        Counted::Process(None)
    }
}

/// One read of an app's counters.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Reading {
    pub counted: Counted,
    /// The device's uptime in milliseconds, so two readings give the time between them on the device's own clock.
    pub up_ms: u64,
    pub wake_locks: Vec<WakeLock>,
    /// The app's CPU time since the device began counting, in milliseconds.
    pub cpu_ms: Option<u64>,
    /// The device's estimate of the app's power use since it began counting, in milliampere hours.
    pub power_mah: Option<f64>,
    /// How long the device has run on its battery since it began counting, in milliseconds; it stands still while
    /// the device charges.
    pub on_battery_ms: Option<u64>,
    /// Why this device names no wake locks, where it names none.
    pub locks_unread: Option<&'static str>,
    /// Why this device gives no power figure for an app, where it gives none.
    pub power_unread: Option<&'static str>,
    pub emulator: bool,
    /// The app's memory now, in kilobytes, where the device counts by process (decision D1151).
    pub memory_kb: Option<u64>,
    /// Bytes the app's processes have read from and written to storage since they began, where the device says.
    pub disk_read: Option<u64>,
    pub disk_written: Option<u64>,
}

/// How a window began.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Window {
    /// The app was sent home and left for this long.
    Background,
    /// From a baseline that `drain --begin` kept.
    SinceBaseline,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub app: String,
    pub window: Window,
    pub seconds: f64,
    pub wake_locks: Vec<WakeLock>,
    pub cpu_ms: Option<u64>,
    pub power_mah: Option<f64>,
    /// Why `cpu_ms` is missing, where the app's process did not last the window.
    pub cpu_unread: Option<&'static str>,
    /// [`Reading::locks_unread`] and [`Reading::power_unread`].
    pub locks_unread: Option<&'static str>,
    pub power_unread: Option<&'static str>,
    /// A phone that charged for the whole window: its battery statistics counted nothing.
    pub on_charge: bool,
    pub emulator: bool,
    /// What the app's memory grew by over the window, in kilobytes; and what its processes read and wrote, in bytes.
    /// Each only when the same process was counted at both ends (decision D1151).
    pub memory_growth_kb: Option<i64>,
    pub disk_read: Option<u64>,
    pub disk_written: Option<u64>,
}

/// A lock's time in the window: what its held time grew by since the first reading, or, for one taken inside the
/// window, its held time cut at the window.
fn within(lock: &WakeLock, before: &Reading, window_ms: u64) -> WakeLock {
    let earlier = before
        .wake_locks
        .iter()
        .find(|b| b.tag == lock.tag)
        .and_then(|b| b.held_ms);
    WakeLock {
        tag: lock.tag.clone(),
        held_ms: lock.held_ms.map(|now| match earlier {
            Some(then) => now.saturating_sub(then),
            None => now.min(window_ms),
        }),
    }
}

pub fn report(app: &str, window: Window, before: &Reading, after: &Reading) -> Report {
    let window_ms = after.up_ms.saturating_sub(before.up_ms);
    let on_charge = !after.emulator
        && matches!((before.on_battery_ms, after.on_battery_ms), (Some(a), Some(b)) if b <= a);
    let spent = after
        .cpu_ms
        .zip(before.cpu_ms)
        .map(|(a, b)| a.saturating_sub(b))
        .filter(|_| !on_charge);
    let same = match (before.counted, after.counted) {
        (Counted::Process(Some(was)), Counted::Process(Some(is))) => was == is,
        (Counted::User(was), Counted::User(is)) => was == is,
        _ => false,
    };
    let grew = |a: Option<u64>, b: Option<u64>| a.zip(b).filter(|_| same);
    let (cpu_ms, cpu_unread) = match (before.counted, after.counted) {
        (Counted::Process(_), Counted::Process(None)) => (
            None,
            Some("the app is not running at the end of the window, so its cpu time is not known"),
        ),
        (Counted::Process(None), Counted::Process(Some(_))) => (after.cpu_ms, None),
        (Counted::Process(Some(was)), Counted::Process(Some(is))) if was != is => (
            None,
            Some("the app started again in the window, so its cpu time is not known"),
        ),
        _ => (spent, None),
    };
    Report {
        app: app.to_string(),
        window,
        seconds: window_ms as f64 / 1000.0,
        wake_locks: after
            .wake_locks
            .iter()
            .map(|l| within(l, before, window_ms))
            .collect(),
        cpu_ms,
        cpu_unread,
        locks_unread: after.locks_unread,
        power_unread: after.power_unread,
        power_mah: if after.emulator || on_charge {
            None
        } else {
            after
                .power_mah
                .zip(before.power_mah)
                .map(|(a, b)| (a - b).max(0.0))
        },
        on_charge,
        emulator: after.emulator,
        memory_growth_kb: grew(before.memory_kb, after.memory_kb).map(|(a, b)| {
            i64::try_from(b).unwrap_or(i64::MAX) - i64::try_from(a).unwrap_or(i64::MAX)
        }),
        disk_read: grew(before.disk_read, after.disk_read).map(|(a, b)| b.saturating_sub(a)),
        disk_written: grew(before.disk_written, after.disk_written)
            .map(|(a, b)| b.saturating_sub(a)),
    }
}

fn bytes(n: u64) -> String {
    match n {
        0..=1_023 => format!("{n} B"),
        1_024..=1_048_575 => format!("{} KB", n / 1_024),
        _ => format!("{:.1} MB", n as f64 / 1_048_576.0),
    }
}

fn span(ms: u64) -> String {
    match ms {
        0..=999 => format!("{ms} ms"),
        1_000..=59_999 => format!("{} s", ms / 1000),
        60_000..=3_599_999 => format!("{} min", ms / 60_000),
        _ => format!("{} h", ms / 3_600_000),
    }
}

impl Report {
    /// `dev.example over 60 s in the background: wake lock "jobs:drain" held for 3 min, cpu 0.4 s`
    pub fn line(&self) -> String {
        let window = match self.window {
            Window::Background => "in the background",
            Window::SinceBaseline => "since the baseline",
        };
        let mut parts = Vec::new();
        if self.wake_locks.is_empty() && self.locks_unread.is_none() {
            parts.push("no wake lock held".to_string());
        }
        for lock in self.wake_locks.iter().take(3) {
            parts.push(match lock.held_ms {
                Some(ms) => format!("wake lock \"{}\" held for {}", lock.tag, span(ms)),
                None => format!("wake lock \"{}\" held", lock.tag),
            });
        }
        if self.wake_locks.len() > 3 {
            parts.push(format!("+{} more", self.wake_locks.len() - 3));
        }
        if let Some(ms) = self.cpu_ms {
            parts.push(format!("cpu {:.1} s", ms as f64 / 1000.0));
        }
        parts.extend(self.cpu_unread.map(str::to_string));
        if let Some(kb) = self.memory_growth_kb {
            parts.push(format!(
                "memory {:+} MB",
                (kb as f64 / 1024.0).round() as i64
            ));
        }
        match (self.disk_read, self.disk_written) {
            (Some(r), Some(w)) => {
                parts.push(format!("disk read {}, written {}", bytes(r), bytes(w)))
            }
            (Some(r), None) => parts.push(format!("disk read {}", bytes(r))),
            (None, Some(w)) => parts.push(format!("disk written {}", bytes(w))),
            (None, None) => {}
        }
        match (self.power_mah, self.emulator) {
            (Some(mah), _) if self.seconds > 0.0 => parts.push(format!(
                "{mah:.2} mAh ({:.2} mAh/min)",
                mah * 60.0 / self.seconds
            )),
            (Some(mah), _) => parts.push(format!("{mah:.2} mAh")),
            (None, _) if self.power_unread.is_some() => {
                parts.extend(self.power_unread.map(str::to_string))
            }
            (None, true) => parts.push("power estimate needs a phone".to_string()),
            (None, false) if self.on_charge => {
                parts.push("cpu and power are not counted while the phone charges".to_string())
            }
            (None, false) => {}
        }
        parts.extend(self.locks_unread.map(str::to_string));
        format!(
            "{} over {:.0} s {window}: {}",
            self.app,
            self.seconds,
            parts.join(", ")
        )
    }

    pub fn to_value(&self) -> Value {
        let mut v = json!({
            "app": self.app,
            "window": match self.window { Window::Background => "background", Window::SinceBaseline => "baseline" },
            "seconds": (self.seconds * 10.0).round() / 10.0,
            "wake_locks": self.wake_locks,
            "cpu_ms": self.cpu_ms,
            "power_mah": self.power_mah,
            "on_charge": self.on_charge,
            "emulator": self.emulator,
            "line": self.line(),
        });
        if self.locks_unread.is_some() {
            v["wake_locks"] = Value::Null;
        }
        if let Some(ms) = self.cpu_ms.filter(|_| self.seconds > 0.0) {
            v["cpu_percent"] = json!((ms as f64 / (self.seconds * 10.0) * 10.0).round() / 10.0);
        }
        for (key, n) in [
            ("disk_read", self.disk_read),
            ("disk_written", self.disk_written),
        ] {
            if let Some(n) = n {
                v[key] = json!(n);
            }
        }
        if let Some(kb) = self.memory_growth_kb {
            v["memory_growth_kb"] = json!(kb);
        }
        for (key, why) in [
            ("cpu_unread", self.cpu_unread),
            ("wake_locks_unread", self.locks_unread),
            ("power_unread", self.power_unread),
        ] {
            if let Some(why) = why {
                v[key] = json!(why);
            }
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(
        up_ms: u64,
        cpu_ms: u64,
        mah: f64,
        locks: &[(&str, u64)],
        emulator: bool,
    ) -> Reading {
        Reading {
            counted: Counted::User(10234),
            up_ms,
            wake_locks: locks
                .iter()
                .map(|(t, ms)| WakeLock {
                    tag: (*t).into(),
                    held_ms: Some(*ms),
                })
                .collect(),
            cpu_ms: Some(cpu_ms),
            power_mah: Some(mah),
            on_battery_ms: None,
            emulator,
            ..Reading::default()
        }
    }

    #[test]
    fn a_wake_lock_held_in_the_background_is_named_with_how_long_it_has_been_held() {
        let a = reading(1_000_000, 5_000, 0.0, &[("jobs:drain", 3_000)], true);
        let b = reading(1_060_200, 5_400, 0.0, &[("jobs:drain", 63_000)], true);
        let r = report("dev.example", Window::Background, &a, &b);
        assert_eq!(
            r.line(),
            "dev.example over 60 s in the background: wake lock \"jobs:drain\" held for 1 min, cpu 0.4 s, power estimate needs a phone"
        );
    }

    #[test]
    fn a_lock_held_before_the_window_counts_only_the_window_and_one_taken_inside_is_cut_at_it() {
        let a = reading(0, 0, 0.0, &[("old", 10_000)], true);
        let b = reading(9_000, 0, 0.0, &[("old", 19_000), ("new", 50_000)], true);
        let r = report("a.b", Window::SinceBaseline, &a, &b);
        assert_eq!(r.wake_locks[0].held_ms, Some(9_000));
        assert_eq!(r.wake_locks[1].held_ms, Some(9_000));
    }

    #[test]
    fn nothing_held_says_so_and_a_phone_gives_the_estimate_and_its_rate() {
        let a = reading(0, 1_000, 10.0, &[], false);
        let b = reading(120_000, 1_100, 10.5, &[], false);
        let r = report("dev.example", Window::SinceBaseline, &a, &b);
        assert_eq!(
            r.line(),
            "dev.example over 120 s since the baseline: no wake lock held, cpu 0.1 s, 0.50 mAh (0.25 mAh/min)"
        );
    }

    #[test]
    fn a_phone_on_charge_gets_its_wake_locks_and_no_cpu_or_power_figure() {
        let mut a = reading(0, 0, 0.0, &[("jobs:drain", 1_000)], false);
        let mut b = reading(30_000, 0, 0.0, &[("jobs:drain", 31_000)], false);
        a.on_battery_ms = Some(37_853_545);
        b.on_battery_ms = Some(37_853_545);
        let r = report("dev.example", Window::Background, &a, &b);
        assert_eq!(
            r.line(),
            "dev.example over 30 s in the background: wake lock \"jobs:drain\" held for 30 s, cpu and power are not counted while the phone charges"
        );
        let v = r.to_value();
        assert!(v["power_mah"].is_null() && v["cpu_ms"].is_null(), "{v}");
        assert_eq!(v["on_charge"], true);
        b.on_battery_ms = Some(37_883_545);
        let off = report("dev.example", Window::Background, &a, &b);
        assert!(
            off.line().ends_with("cpu 0.0 s, 0.00 mAh (0.00 mAh/min)"),
            "{}",
            off.line()
        );
    }

    fn by_process(up_ms: u64, pid: Option<u32>, cpu_ms: Option<u64>) -> Reading {
        Reading {
            counted: Counted::Process(pid),
            up_ms,
            cpu_ms,
            locks_unread: Some("this system has no wake locks"),
            power_unread: Some("no power figure is read"),
            emulator: true,
            ..Reading::default()
        }
    }

    #[test]
    fn where_nothing_names_a_wake_lock_or_a_power_figure_the_report_says_why_not_that_there_is_none()
     {
        let a = by_process(0, Some(7), Some(1_000));
        let b = by_process(10_000, Some(7), Some(5_200));
        let r = report("a.b", Window::Background, &a, &b);
        assert_eq!(
            r.line(),
            "a.b over 10 s in the background: cpu 4.2 s, no power figure is read, this system has no wake locks"
        );
        let v = r.to_value();
        assert!(v["wake_locks"].is_null() && v["power_mah"].is_null(), "{v}");
        assert_eq!(v["wake_locks_unread"], "this system has no wake locks");
        assert_eq!(v["power_unread"], "no power figure is read");
    }

    #[test]
    fn cpu_time_counted_by_process_is_not_subtracted_across_two_processes() {
        let line = |a: &Reading, b: &Reading| {
            let r = report("a.b", Window::Background, a, b);
            (r.cpu_ms, r.line())
        };
        let before = by_process(0, Some(7), Some(9_000));
        let (cpu, text) = line(&before, &by_process(10_000, Some(8), Some(300)));
        assert_eq!(cpu, None);
        assert!(
            text.contains("the app started again in the window, so its cpu time is not known"),
            "{text}"
        );
        let (cpu, text) = line(&before, &by_process(10_000, None, None));
        assert_eq!(cpu, None);
        assert!(
            text.contains(
                "the app is not running at the end of the window, so its cpu time is not known"
            ),
            "{text}"
        );
        let (cpu, _) = line(
            &by_process(0, None, None),
            &by_process(10_000, Some(9), Some(300)),
        );
        assert_eq!(
            cpu,
            Some(300),
            "a process that began in the window spent all its time in it"
        );
    }

    #[test]
    fn an_iphones_window_gives_memory_growth_disk_bytes_and_a_cpu_rate_of_the_same_process() {
        let at = |up_ms: u64, pid, cpu_ms, kb, read, written| Reading {
            memory_kb: Some(kb),
            disk_read: Some(read),
            disk_written: Some(written),
            ..by_process(up_ms, pid, Some(cpu_ms))
        };
        let a = at(0, Some(7), 1_000, 40_960, 1_000, 0);
        let b = at(20_000, Some(7), 6_000, 53_248, 2_098_152, 307_200);
        let r = report("dev.x", Window::SinceBaseline, &a, &b);
        assert_eq!(
            (r.memory_growth_kb, r.disk_read, r.disk_written),
            (Some(12_288), Some(2_097_152), Some(307_200))
        );
        assert_eq!(
            r.line(),
            "dev.x over 20 s since the baseline: cpu 5.0 s, memory +12 MB, disk read 2.0 MB, written 300 KB, no power figure is read, this system has no wake locks"
        );
        let v = r.to_value();
        assert_eq!(v["cpu_percent"], 25.0, "5 s of cpu in 20 s");
        assert_eq!(
            (v["disk_read"].clone(), v["memory_growth_kb"].clone()),
            (json!(2_097_152), json!(12_288))
        );
        let restarted = report(
            "dev.x",
            Window::SinceBaseline,
            &a,
            &at(20_000, Some(8), 10, 9, 9, 9),
        );
        assert_eq!(
            (
                restarted.memory_growth_kb,
                restarted.disk_read,
                restarted.disk_written
            ),
            (None, None, None),
            "a new process's counters began at zero"
        );
        let shrank = report(
            "dev.x",
            Window::Background,
            &a,
            &at(1_000, Some(7), 1_000, 20_480, 1_000, 0),
        );
        assert_eq!(shrank.memory_growth_kb, Some(-20_480));
        assert!(shrank.line().contains("memory -20 MB"), "{}", shrank.line());
    }

    #[test]
    fn an_emulators_power_estimate_is_left_out_of_the_value() {
        let a = reading(0, 0, 3.0, &[], true);
        let b = reading(10_000, 0, 9.0, &[], true);
        let v = report("a.b", Window::Background, &a, &b).to_value();
        assert!(v["power_mah"].is_null(), "{v}");
        assert_eq!(v["emulator"], true);
    }
}
