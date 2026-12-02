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

/// The newest crash of `bundle_id` on the Simulator `udid` since `since`, as the exception and the first frame of the
/// app's own code on the thread that crashed: `EXC_BREAKPOINT (SIGTRAP) in
/// AppDelegate.application(_:didFinishLaunchingWithOptions:)`. A crash is dated by the report's `captureTime`: macOS
/// writes a report some 24 s after the crash, and touches old ones again.
pub fn crash_of(dir: &Path, udid: &str, bundle_id: &str, since: SystemTime) -> Option<String> {
    let mut newest: Option<(SystemTime, String)> = None;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "ips") {
            continue;
        }
        let Ok(modified) = entry.metadata().and_then(|m| m.modified()) else {
            continue;
        };
        if modified < since {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        if let Some((at, what)) = describe(&text, udid, bundle_id)
            && at >= since
            && newest.as_ref().is_none_or(|(t, _)| *t < at)
        {
            newest = Some((at, what));
        }
    }
    newest.map(|(_, what)| what)
}

/// The words SpringBoard logs when an app's process ends.
pub const EXITED: &str = "Process exited: <RBSProcessExitContext";

/// The signals a crash raises.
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
    if line.contains("code:force-quit(") || line.contains("| voluntary>") {
        return AppExit::Stopped;
    }
    let signal = line
        .split_once("domain:signal(")
        .and_then(|(_, rest)| rest.split_once("code:"))
        .and_then(|(_, rest)| rest.split_once('('));
    match signal {
        Some((name, _)) if CRASH_SIGNALS.contains(&name) => AppExit::Crashed(name.to_string()),
        _ => AppExit::Ended,
    }
}

fn describe(report: &str, udid: &str, bundle_id: &str) -> Option<(SystemTime, String)> {
    let (head, body) = report.split_once('\n')?;
    let head: Value = serde_json::from_str(head).ok()?;
    if head["bundleID"] != bundle_id {
        return None;
    }
    let body: Value = serde_json::from_str(body).ok()?;
    if !body["procPath"]
        .as_str()?
        .contains(&format!("/CoreSimulator/Devices/{udid}/"))
    {
        return None;
    }
    let at = captured(body["captureTime"].as_str()?)?;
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
    Some((at, what))
}

/// `2026-12-02 09:23:53.2298 +0000`, as a crash report writes it.
fn captured(text: &str) -> Option<SystemTime> {
    let mut parts = text.split(' ');
    let (date, time, zone) = (parts.next()?, parts.next()?, parts.next()?);
    let (hours, minutes) = zone.split_at_checked(3)?;
    plist::Date::from_xml_format(&format!("{date}T{time}{hours}:{minutes}"))
        .ok()
        .map(SystemTime::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const APP: &str = "dev.example.app";
    const SIM: &str = "11111111-AAAA";

    fn stamp(at: SystemTime) -> String {
        let text = plist::Date::from(at).to_xml_format();
        text.replace('T', " ").replace('Z', " +0000")
    }

    fn report(bundle: &str, udid: &str, at: SystemTime, signal: &str, symbol: &str) -> String {
        let at = stamp(at);
        let sim = format!("/Users/x/Library/Developer/CoreSimulator/Devices/{udid}/data");
        format!(
            r#"{{"app_name":"Example","bundleID":"{bundle}"}}
{{"captureTime":"{at}","procPath":"{sim}/Containers/Bundle/Application/A/Example.app/Example",
"exception":{{"type":"EXC_BREAKPOINT","signal":"{signal}"}},"faultingThread":0,
"threads":[{{"frames":[
 {{"imageIndex":1,"symbol":"_assertionFailure(_:_:file:line:flags:)"}},
 {{"imageIndex":0,"symbol":"{symbol}"}},
 {{"imageIndex":1,"symbol":"-[UIApplication run]"}}]}}],
"usedImages":[{{"path":"{sim}/Containers/Bundle/Application/A/Example.app/Example.debug.dylib"}},
 {{"path":"/usr/lib/swift/libswiftCore.dylib"}}]}}"#
        )
    }

    fn ago(seconds: u64) -> SystemTime {
        SystemTime::now() - Duration::from_secs(seconds)
    }

    #[test]
    fn a_crash_is_the_exception_and_the_first_frame_in_the_apps_own_code() {
        let text = report(APP, SIM, ago(1), "SIGTRAP", "AppDelegate.start()");
        let (_, what) = describe(&text, SIM, APP).unwrap();
        assert_eq!(what, "EXC_BREAKPOINT (SIGTRAP) in AppDelegate.start()");
    }

    #[test]
    fn a_reports_time_is_read_with_its_fraction_and_its_zone() {
        let at = captured("1970-01-02 05:30:00.2500 +0530").unwrap();
        assert_eq!(
            at.duration_since(SystemTime::UNIX_EPOCH).unwrap(),
            Duration::from_millis(86_400_250)
        );
        assert_eq!(captured("yesterday"), None);
    }

    #[test]
    fn another_apps_report_is_not_this_apps_crash() {
        let other = report("dev.other", SIM, ago(1), "SIGTRAP", "f");
        assert_eq!(describe(&other, SIM, APP), None);
        assert_eq!(describe("not json\nnot json", SIM, APP), None);
    }

    #[test]
    fn another_simulators_crash_of_the_same_app_is_not_this_ones() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Example-theirs.ips"),
            report(APP, "22222222-BBBB", ago(1), "SIGTRAP", "theirs()"),
        )
        .unwrap();
        assert_eq!(crash_of(dir.path(), SIM, APP, ago(60)), None);
    }

    #[test]
    fn of_two_reports_the_later_crash_wins_not_the_later_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Example-new.ips"),
            report(APP, SIM, ago(30), "SIGTRAP", "new()"),
        )
        .unwrap();
        std::fs::write(
            dir.path().join("Example-older-written-last.ips"),
            report(APP, SIM, ago(50), "SIGSEGV", "older()"),
        )
        .unwrap();
        std::fs::write(dir.path().join("note.txt"), "x").unwrap();
        assert_eq!(
            crash_of(dir.path(), SIM, APP, ago(60)).as_deref(),
            Some("EXC_BREAKPOINT (SIGTRAP) in new()")
        );
        assert_eq!(crash_of(dir.path(), SIM, "dev.other", ago(60)), None);
    }

    #[test]
    fn an_older_report_that_macos_writes_to_again_is_not_a_new_crash() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Example-old.ips");
        std::fs::write(&path, report(APP, SIM, ago(600), "SIGTRAP", "old()")).unwrap();
        std::fs::File::options()
            .append(true)
            .open(&path)
            .unwrap()
            .set_modified(SystemTime::now())
            .unwrap();
        assert_eq!(crash_of(dir.path(), SIM, APP, ago(60)), None);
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
    fn a_force_quit_or_an_exit_of_its_own_is_a_stop_and_a_kill_only_ended_the_app() {
        let forced = exited(APP, 41, "frontboard(10) code:force-quit(0xfbfbfbfb)");
        assert_eq!(exit_in(&forced, APP), AppExit::Stopped);
        let quit = format!(
            "2026-01-02 10:00:00.000 Df SpringBoard[100:1] [com.apple.FrontBoard:Process] [app<{APP}>:41] Process exited: <RBSProcessExitContext| voluntary>."
        );
        assert_eq!(exit_in(&quit, APP), AppExit::Stopped);
        for code in ["SIGKILL(9)", "SIGTERM(15)"] {
            let killed = exited(APP, 41, &format!("signal(2) code:{code}"));
            assert_eq!(exit_in(&killed, APP), AppExit::Ended);
        }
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
        assert_eq!(exit_in(&both, APP), AppExit::Stopped);
    }
}
