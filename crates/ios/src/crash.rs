//! The crash an app of the Simulator left behind: macOS writes a report for it under `~/Library/Logs/DiagnosticReports`
//! (decision D356).

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;

/// Where macOS keeps the crash reports of the processes it runs, a Simulator's apps among them.
pub fn reports_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(Path::new(&home).join("Library/Logs/DiagnosticReports"))
}

/// The newest crash of `bundle_id` whose report was made since `since`, as the exception and the first frame of the app's own code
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
        if made < since || newest.as_ref().is_some_and(|(t, _)| *t >= made) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        if let Some(what) = describe(&text, bundle_id) {
            newest = Some((made, what));
        }
    }
    newest.map(|(_, what)| what)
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
}
