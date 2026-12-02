//! The crash an app of the Simulator left behind: macOS writes a report for it under `~/Library/Logs/DiagnosticReports`
//! (decision D356).

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use phonedriver_core::device::AppExit;
use serde_json::Value;

/// Where macOS keeps the crash reports of the processes it runs, a Simulator's apps among them.
pub fn reports_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(Path::new(&home).join("Library/Logs/DiagnosticReports"))
}

/// The newest crash of `bundle_id` since `since`, as the exception and the first frame of the app's own code
/// on the thread that crashed: `EXC_BREAKPOINT (SIGTRAP) in AppDelegate.application(_:didFinishLaunchingWithOptions:)`.
pub fn crash_of(dir: &Path, bundle_id: &str, since: SystemTime) -> Option<String> {
    let mut newest: Option<(SystemTime, String)> = None;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "ips") {
            continue;
        }
        // Observed on macOS 27 with 25 reports kept for one app, its limit: a further crash got no report of its own
        // and the last one's file was written to again (decision D505).
        let Ok(made) = entry
            .metadata()
            .and_then(|m| m.created().or_else(|_| m.modified()))
        else {
            continue;
        };
        if made < since {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        // Observed on the Mac mini: macOS wrote a report 12 to 26 s after its crash, after the next crash had
        // happened (decision D606).
        let crashed = captured(&text).unwrap_or(made);
        if crashed < since || newest.as_ref().is_some_and(|(t, _)| *t >= crashed) {
            continue;
        }
        if let Some(what) = describe(&text, bundle_id) {
            newest = Some((crashed, what));
        }
    }
    newest.map(|(_, what)| what)
}

/// When the process of `report` crashed: its `captureTime`, such as `2026-12-02 09:35:15.4193 +0530`.
fn captured(report: &str) -> Option<SystemTime> {
    let (_, body) = report.split_once('\n')?;
    let body: Value = serde_json::from_str(body).ok()?;
    let mut parts = body["captureTime"].as_str()?.split(' ');
    let mut date = parts.next()?.split('-').map(str::parse::<i64>);
    let mut time = parts.next()?.split(':').map(str::parse::<f64>);
    let zone: i64 = parts.next()?.parse().ok()?;
    let (year, month, day) = (date.next()?.ok()?, date.next()?.ok()?, date.next()?.ok()?);
    let clock = time.next()?.ok()? * 3600.0 + time.next()?.ok()? * 60.0 + time.next()?.ok()?;
    // Days since 1970-01-01 in the Gregorian calendar, counting years from March so that a leap day ends one.
    let year = year - i64::from(month <= 2);
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = year * 365 + year / 4 - year / 100 + year / 400 + of_year - 719_468;
    let offset = (zone / 100) * 3600 + (zone % 100) * 60;
    let seconds = (days * 86_400 - offset) as f64 + clock;
    SystemTime::UNIX_EPOCH.checked_add(std::time::Duration::try_from_secs_f64(seconds).ok()?)
}

/// The words SpringBoard logs when an app's process ends.
pub const EXITED: &str = "Process exited: <RBSProcessExitContext";

/// The signals a crash raises. A `SIGKILL` is someone stopping the app, as a `force-quit` is.
const CRASH_SIGNALS: [&str; 7] = [
    "SIGTRAP", "SIGABRT", "SIGSEGV", "SIGBUS", "SIGILL", "SIGFPE", "SIGSYS",
];

/// How `bundle_id`'s process last ended in these lines of a Simulator's log, as `log show --style compact` prints
/// SpringBoard's `Process exited` lines.
pub fn exit_in(log: &str, bundle_id: &str) -> AppExit {
    let ours = format!("[app<{bundle_id}>:");
    let Some(line) = log
        .lines()
        .rev()
        .find(|l| l.contains(&ours) && l.contains(EXITED))
    else {
        return AppExit::Alive;
    };
    let signal = line
        .split_once("domain:signal(")
        .and_then(|(_, rest)| rest.split_once("code:"))
        .and_then(|(_, rest)| rest.split_once('('));
    match signal {
        Some((name, _)) if CRASH_SIGNALS.contains(&name) => AppExit::Crashed(name.to_string()),
        _ => AppExit::Ended,
    }
}

fn describe(report: &str, bundle_id: &str) -> Option<String> {
    let (head, body) = report.split_once('\n')?;
    let head: Value = serde_json::from_str(head).ok()?;
    if head["bundleID"] != bundle_id {
        return None;
    }
    let body: Value = serde_json::from_str(body).ok()?;
    let kind = body["exception"]["type"].as_str()?;
    let mut what = match body["exception"]["signal"].as_str() {
        Some(signal) => format!("{kind} ({signal})"),
        None => kind.to_string(),
    };
    let thread = &body["threads"][body["faultingThread"].as_u64()? as usize];
    let own = |frame: &&Value| {
        body["usedImages"][frame["imageIndex"].as_u64().unwrap_or(u64::MAX) as usize]["path"]
            .as_str()
            .is_some_and(|p| p.contains("/Containers/Bundle/Application/"))
    };
    if let Some(symbol) = thread["frames"]
        .as_array()
        .and_then(|frames| frames.iter().find(own))
        .and_then(|frame| frame["symbol"].as_str())
    {
        what.push_str(&format!(" in {symbol}"));
    }
    Some(what)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const APP: &str = "dev.example.app";

    fn report(bundle: &str, signal: &str, symbol: &str) -> String {
        format!(
            r#"{{"app_name":"Example","bundleID":"{bundle}"}}
{{"exception":{{"type":"EXC_BREAKPOINT","signal":"{signal}"}},"faultingThread":0,
"threads":[{{"frames":[
 {{"imageIndex":1,"symbol":"_assertionFailure(_:_:file:line:flags:)"}},
 {{"imageIndex":0,"symbol":"{symbol}"}},
 {{"imageIndex":1,"symbol":"-[UIApplication run]"}}]}}],
"usedImages":[{{"path":"/Users/x/Library/Developer/CoreSimulator/Devices/U/data/Containers/Bundle/Application/A/Example.app/Example.debug.dylib"}},
 {{"path":"/usr/lib/swift/libswiftCore.dylib"}}]}}"#
        )
    }

    #[test]
    fn a_crash_is_the_exception_and_the_first_frame_in_the_apps_own_code() {
        let what = describe(&report(APP, "SIGTRAP", "AppDelegate.start()"), APP).unwrap();
        assert_eq!(what, "EXC_BREAKPOINT (SIGTRAP) in AppDelegate.start()");
    }

    #[test]
    fn another_apps_report_is_not_this_apps_crash() {
        assert_eq!(describe(&report("dev.other", "SIGTRAP", "f"), APP), None);
        assert_eq!(describe("not json\nnot json", APP), None);
    }

    #[test]
    fn only_a_report_since_the_launch_counts_and_the_newest_wins() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("Example-old.ips");
        std::fs::write(&old, report(APP, "SIGSEGV", "old()")).unwrap();
        let before = SystemTime::now() + Duration::from_millis(50);
        std::thread::sleep(Duration::from_millis(120));
        assert_eq!(crash_of(dir.path(), APP, before), None);
        std::fs::write(
            dir.path().join("Example-new.ips"),
            report(APP, "SIGTRAP", "new()"),
        )
        .unwrap();
        std::fs::write(dir.path().join("note.txt"), "x").unwrap();
        assert_eq!(
            crash_of(dir.path(), APP, before).as_deref(),
            Some("EXC_BREAKPOINT (SIGTRAP) in new()")
        );
        assert_eq!(crash_of(dir.path(), "dev.other", before), None);
    }

    /// `2026-12-02 15:05:15.4193 +0530`, as a report writes it, for the moment `at`.
    fn stamp(at: SystemTime) -> String {
        let seconds =
            at.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs() + 5 * 3600 + 1800;
        let (days, rest) = ((seconds / 86400) as i64, seconds % 86400);
        let (mut year, mut left) = (1970, days);
        let leap = |y: i64| y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
        while left >= 365 + i64::from(leap(year)) {
            left -= 365 + i64::from(leap(year));
            year += 1;
        }
        let mut month = 0;
        let lengths = [
            31,
            28 + i64::from(leap(year)),
            31,
            30,
            31,
            30,
            31,
            31,
            30,
            31,
            30,
            31,
        ];
        while left >= lengths[month] {
            left -= lengths[month];
            month += 1;
        }
        format!(
            "{year}-{:02}-{:02} {:02}:{:02}:{:02}.0000 +0530",
            month + 1,
            left + 1,
            rest / 3600,
            rest / 60 % 60,
            rest % 60
        )
    }

    /// Seen on the Mac mini: the report of one crash was written 12 to 26 s later, after the tap that caused the next
    /// one had begun, and that tap's reply named it.
    #[test]
    fn a_report_written_late_for_an_earlier_crash_is_not_this_ones() {
        let dir = tempfile::tempdir().unwrap();
        let since = SystemTime::now() - Duration::from_secs(2);
        let write = |name: &str, symbol: &str, at: SystemTime| {
            let text = report(APP, "SIGTRAP", symbol).replacen(
                r#"{"exception""#,
                &format!(r#"{{"captureTime":"{}","exception""#, stamp(at)),
                1,
            );
            std::fs::write(dir.path().join(name), text).unwrap();
        };
        write(
            "Example-late.ips",
            "earlier()",
            since - Duration::from_secs(20),
        );
        assert_eq!(crash_of(dir.path(), APP, since), None);
        write("Example-own.ips", "own()", since + Duration::from_secs(1));
        write(
            "Example-later.ips",
            "later()",
            since - Duration::from_secs(10),
        );
        assert_eq!(
            crash_of(dir.path(), APP, since).as_deref(),
            Some("EXC_BREAKPOINT (SIGTRAP) in own()")
        );
    }

    #[test]
    fn an_older_report_that_macos_writes_to_again_is_not_a_new_crash() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Example-old.ips");
        std::fs::write(&path, report(APP, "SIGTRAP", "old()")).unwrap();
        std::thread::sleep(Duration::from_millis(120));
        let since = SystemTime::now();
        std::thread::sleep(Duration::from_millis(120));
        std::fs::File::options()
            .append(true)
            .open(&path)
            .unwrap()
            .set_modified(SystemTime::now())
            .unwrap();
        assert_eq!(crash_of(dir.path(), APP, since), None);
    }

    fn exited(bundle: &str, pid: u32, status: &str) -> String {
        format!(
            "2026-01-02 10:00:00.000 Df SpringBoard[100:1] [com.apple.FrontBoard:Process] [app<{bundle}>:{pid}] Process exited: <RBSProcessExitContext| specific, status:<RBSProcessExitStatus| domain:{status}>>."
        )
    }

    #[test]
    fn a_signal_that_a_crash_raises_is_a_crash_named_by_the_signal() {
        for (code, name) in [
            ("SIGTRAP(5)", "SIGTRAP"),
            ("SIGSEGV(11)", "SIGSEGV"),
            ("SIGABRT(6)", "SIGABRT"),
        ] {
            let log = exited(APP, 41, &format!("signal(2) code:{code}"));
            assert_eq!(exit_in(&log, APP), AppExit::Crashed(name.into()), "{log}");
        }
    }

    #[test]
    fn a_stop_or_a_kill_ended_the_app_and_is_not_a_crash() {
        let stopped = exited(APP, 41, "frontboard(10) code:force-quit(0xfbfbfbfb)");
        assert_eq!(exit_in(&stopped, APP), AppExit::Ended);
        let killed = exited(APP, 41, "signal(2) code:SIGKILL(9)");
        assert_eq!(exit_in(&killed, APP), AppExit::Ended);
    }

    #[test]
    fn no_exit_line_of_the_app_is_an_app_that_lives_and_the_last_one_wins() {
        let other = exited("dev.other", 7, "signal(2) code:SIGTRAP(5)");
        assert_eq!(exit_in(&other, APP), AppExit::Alive);
        assert_eq!(exit_in("", APP), AppExit::Alive);
        let longer = exited("dev.example.app.share", 8, "signal(2) code:SIGTRAP(5)");
        assert_eq!(exit_in(&longer, APP), AppExit::Alive);
        let both = format!(
            "{}\n{}",
            exited(APP, 41, "signal(2) code:SIGTRAP(5)"),
            exited(APP, 42, "frontboard(10) code:force-quit(0xfbfbfbfb)")
        );
        assert_eq!(exit_in(&both, APP), AppExit::Ended);
    }
}
