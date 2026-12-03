//! The events of the agent's activity controller, which Android calls as an app crashes or stops answering
//! (decision D681).

use phonedriver_core::device::{AppId, LogReply, LogRequest};
use phonedriver_core::fault::{Faults, Kind};
use serde_json::Value;
use tokio::sync::watch;
use tokio::time::Instant;

use crate::logs;

pub(crate) fn hear(faults: &watch::Sender<Faults>, frame: &Value) -> bool {
    let text = |key: &str| frame[key].as_str().unwrap_or_default();
    if let Some(total) = frame["dropped"].as_u64() {
        faults.send_if_modified(|f| {
            f.dropped(total);
            false
        });
    }
    match frame["ev"].as_str() {
        Some("fault_watch") => {
            faults.send_modify(|f| f.watch(frame["live"] == true));
        }
        Some("crashed") => {
            let app = text("process");
            let what = crash_words(app, text("short"), text("long"), text("stack"));
            faults.send_modify(|f| f.hear(AppId(app.into()), Kind::Crashed, what));
        }
        Some("not_responding") => {
            let what = waiting_for(text("what"));
            faults
                .send_modify(|f| f.hear(AppId(text("process").into()), Kind::NotResponding, what));
        }
        _ => return false,
    }
    true
}

/// The crash in the words the crash log gives it. A native crash has no Java frames, only its signal.
fn crash_words(app: &str, short: &str, long: &str, stack: &str) -> String {
    let native = short == "Native crash";
    logs::exception_and_frame(stack.lines(), app)
        .filter(|_| !native)
        .unwrap_or_else(|| match long.lines().next() {
            Some(line) if !line.trim().is_empty() => line.trim().to_string(),
            _ => short.to_string(),
        })
}

/// Android's annotation up to its first parenthesis or brace. What follows can describe the input event the app did
/// not take, a key's code included on a debuggable build, or the intent a broadcast carried.
fn waiting_for(annotation: &str) -> String {
    let head = annotation
        .split(['(', '{', '\n'])
        .next()
        .unwrap_or_default()
        .trim()
        .trim_end_matches(':');
    match head {
        "" => "Android gave no reason".into(),
        head => head.into(),
    }
}

/// A crash-only log read answered from what was pushed, with no read of the device's log, when the controller was
/// registered for the whole of the time asked about. That there was no crash is only answered when the controller was
/// also heard from in that time.
pub(crate) fn crash_since(faults: &Faults, req: &LogRequest) -> Option<LogReply> {
    let from = Instant::now().checked_sub(req.since)?;
    if !req.crashes || !faults.covers(from) {
        return None;
    }
    let crash = faults
        .of(&req.app, from)
        .rev()
        .find(|f| f.kind == Kind::Crashed)
        .map(|f| f.what.clone());
    (crash.is_some() || faults.proven_since(from)).then(|| LogReply {
        text: String::new(),
        crash,
        pid: None,
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use phonedriver_core::fault::Fault;
    use serde_json::json;

    use super::*;

    const APP: &str = "dev.phonedriver.testbed";

    fn heard(frames: &[Value]) -> Faults {
        let (tx, rx) = watch::channel(Faults::default());
        for frame in frames {
            assert!(hear(&tx, frame), "{frame}");
        }
        rx.borrow().clone()
    }

    fn all(faults: &Faults) -> Vec<Fault> {
        let long_ago = Instant::now() - Duration::from_secs(600);
        faults.of(&AppId(APP.into()), long_ago).cloned().collect()
    }

    #[tokio::test(start_paused = true)]
    async fn a_pushed_java_crash_reads_as_the_crash_log_would_say_it() {
        tokio::time::advance(Duration::from_secs(900)).await;
        let stack = "java.lang.IllegalStateException: planted: the feedback form has no sender\n\
                     \tat android.view.View.performClick(View.java:8000)\n\
                     \tat dev.phonedriver.testbed.Buggy.lambda$feedback$3(Buggy.java:100)\n\
                     \tat dev.phonedriver.testbed.Buggy.other(Buggy.java:101)\n";
        let faults = heard(&[json!({"ev": "crashed", "process": APP,
            "short": "java.lang.IllegalStateException", "long": "planted: the feedback form has no sender",
            "stack": stack})]);
        let all = all(&faults);
        assert_eq!(all[0].kind, Kind::Crashed);
        assert_eq!(
            all[0].what,
            "java.lang.IllegalStateException: planted: the feedback form has no sender at \
             dev.phonedriver.testbed.Buggy.lambda$feedback$3(Buggy.java:100)"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_native_crash_is_its_signal() {
        tokio::time::advance(Duration::from_secs(900)).await;
        let faults = heard(&[
            json!({"ev": "crashed", "process": APP, "short": "Native crash",
            "long": "Native crash: Segmentation fault", "stack": "*** *** ***\nBuild fingerprint: x\n"}),
        ]);
        assert_eq!(all(&faults)[0].what, "Native crash: Segmentation fault");
    }

    #[tokio::test(start_paused = true)]
    async fn an_anr_keeps_what_was_waited_for_and_never_the_event_itself() {
        tokio::time::advance(Duration::from_secs(900)).await;
        let faults = heard(&[
            json!({"ev": "not_responding", "process": APP, "what":
                "Input dispatching timed out (5a1 dev.phonedriver.testbed/.MainActivity (server) is not responding. \
                 Waited 5000ms for KeyEvent(action=DOWN, keyCode=KEYCODE_S))"}),
            json!({"ev": "not_responding", "process": APP,
                "what": "Broadcast of Intent { act=android.intent.action.VIEW (has extras) }"}),
            json!({"ev": "not_responding", "process": APP, "what": ""}),
        ]);
        let what: Vec<String> = all(&faults).into_iter().map(|f| f.what).collect();
        assert_eq!(
            what,
            [
                "Input dispatching timed out",
                "Broadcast of Intent",
                "Android gave no reason"
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_crash_read_is_answered_from_the_push_only_when_the_watch_covers_it() {
        tokio::time::advance(Duration::from_secs(900)).await;
        let (tx, rx) = watch::channel(Faults::default());
        let asked = |secs: u64, crashes: bool| LogRequest {
            app: AppId(APP.into()),
            since: Duration::from_secs(secs),
            crashes,
        };
        hear(&tx, &json!({"ev": "fault_watch", "live": true}));
        tokio::time::advance(Duration::from_secs(10)).await;
        assert_eq!(crash_since(&rx.borrow(), &asked(5, true)), None);
        hear(&tx, &json!({"ev": "fault_watch", "live": true}));
        assert_eq!(
            crash_since(&rx.borrow(), &asked(5, true)),
            Some(LogReply::default()),
            "watched for the whole time, heard from, and no crash"
        );
        assert_eq!(crash_since(&rx.borrow(), &asked(11, true)), None);
        assert_eq!(crash_since(&rx.borrow(), &asked(5, false)), None);
        tokio::time::advance(Duration::from_secs(60)).await;
        assert_eq!(
            crash_since(&rx.borrow(), &asked(5, true)),
            None,
            "the controller said nothing in that time"
        );
        hear(
            &tx,
            &json!({"ev": "crashed", "process": APP, "short": "x", "long": "y",
            "stack": "java.lang.Error: boom\n"}),
        );
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(
            crash_since(&rx.borrow(), &asked(5, true)).and_then(|r| r.crash),
            Some("java.lang.Error: boom".into())
        );
        hear(&tx, &json!({"ev": "fault_watch", "live": false}));
        assert_eq!(crash_since(&rx.borrow(), &asked(5, true)), None);
    }

    #[tokio::test(start_paused = true)]
    async fn an_event_the_agent_dropped_ends_what_the_watch_had_covered() {
        tokio::time::advance(Duration::from_secs(900)).await;
        let (tx, rx) = watch::channel(Faults::default());
        let word = |dropped: u64| json!({"ev": "fault_watch", "live": true, "dropped": dropped});
        hear(&tx, &word(0));
        let before = Instant::now();
        tokio::time::advance(Duration::from_secs(5)).await;
        hear(&tx, &word(2));
        assert!(!rx.borrow().covers(before), "two events never arrived");
        let after = Instant::now();
        tokio::time::advance(Duration::from_secs(5)).await;
        hear(&tx, &word(2));
        assert!(rx.borrow().covers(after), "and none since");
    }

    #[test]
    fn another_frame_is_not_the_controllers() {
        let (tx, _rx) = watch::channel(Faults::default());
        assert!(!hear(&tx, &json!({"ev": "state", "locked": false})));
    }
}
