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
