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
}
