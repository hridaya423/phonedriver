//! Where the time before an app's own draw goes: the connect that boots the agent, opens its two streams and waits for
//! its first picture, split into the parts a launch waits on. Asked for with `PHONEDRIVER_LAUNCH_TIMING=1`, and written
//! once per connect to the daemon's log (task 6 of 0.2.5).
//!
//! A step's time is *inside* the time of the step that names it as `within`, so two rows are never added together: the
//! whole connect holds `agent_start`, `hello`, `video` and `first_frame`, and `agent_start` holds `deploy`. `hello` and
//! `video` can run at once, because the second stream's connection to the device is attached while the first waits for
//! its hello, and the two rows still are not added. A step that did not happen says so instead of reading 0 ms, and
//! every part of a launch this line does not cover is named in it with where it is measured.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// Whether the breakdown was asked for, read once so an ordinary launch pays no environment lookup.
fn asked() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("PHONEDRIVER_LAUNCH_TIMING").is_some())
}

/// What became of one step of a connect.
enum Step {
    Took(Duration),
    /// The step did not happen: a warm agent needs no start, and a jar already on the device needs no push.
    Skipped(&'static str),
}

pub(crate) struct Connect {
    device: String,
    began: Instant,
    steps: Vec<(&'static str, &'static str, Step)>,
}

impl Connect {
    /// A connect being measured, or `None` where nobody asked, which is the whole of what an ordinary connect holds.
    pub(crate) fn asked(device: String) -> Option<Connect> {
        asked().then(|| Connect {
            device,
            began: Instant::now(),
            steps: Vec::new(),
        })
    }

    /// A step that began at `since` and is over now.
    pub(crate) fn took(&mut self, name: &'static str, within: &'static str, since: Instant) {
        self.held(name, within, since.elapsed());
    }

    pub(crate) fn held(&mut self, name: &'static str, within: &'static str, took: Duration) {
        self.steps.push((name, within, Step::Took(took)));
    }

    pub(crate) fn skipped(&mut self, name: &'static str, within: &'static str, why: &'static str) {
        self.steps.push((name, within, Step::Skipped(why)));
    }

    fn line(&self) -> Value {
        line(&self.device, self.began.elapsed(), &self.steps)
    }
}

/// The connect is written when it ends, whether it ended with a device or with an error: a connect that failed is the
/// one whose parts matter most.
impl Drop for Connect {
    fn drop(&mut self) {
        eprintln!("{}: launch timing {}", self.device, self.line());
    }
}

fn ms(took: Duration) -> f64 {
    (took.as_micros() as f64 / 100.0).round() / 10.0
}

/// One line of the daemon's log: the connect's own time, every step with what became of it, and the parts of a launch
/// this line does not cover, so that nothing here reads as the whole of a launch.
fn line(device: &str, connect: Duration, steps: &[(&'static str, &'static str, Step)]) -> Value {
    let spans: Vec<Value> = steps
        .iter()
        .map(|(name, within, step)| {
            let mut span = json!({"name": name, "within": within});
            match step {
                Step::Took(took) => span["ms"] = json!(ms(*took)),
                Step::Skipped(why) => span["skipped"] = json!(why),
            }
            span
        })
        .collect();
    json!({
        "device": device,
        "connect_ms": ms(connect),
        "spans": spans,
        "not_measured": [
            {
                "name": "daemon_start",
                "why": "the daemon starts before it connects to a device: an op's wall time minus that call's own `ms`",
            },
            {
                "name": "device_reach",
                "why": "the daemon finds how the device is reached and asks it which boot it is before this connect begins: the call's `connect` phase minus this line's `connect_ms`",
            },
            {
                "name": "app_draw",
                "why": "the app draws after the launch request: the call's `app_content` and `settle` phases in the trace",
            },
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_that_did_not_run_is_not_a_step_that_took_no_time() {
        let steps = [
            (
                "deploy",
                "agent_start",
                Step::Skipped("the jar was already on the device"),
            ),
            (
                "hello",
                "connect",
                Step::Took(Duration::from_micros(12_340)),
            ),
        ];
        let line = line("android:emulator-5554", Duration::from_millis(1500), &steps);
        assert_eq!(line["device"], "android:emulator-5554");
        assert_eq!(line["connect_ms"], 1500.0);
        assert!(line["spans"][0].get("ms").is_none());
        assert_eq!(
            line["spans"][0]["skipped"],
            "the jar was already on the device"
        );
        assert_eq!(line["spans"][0]["within"], "agent_start");
        assert_eq!(line["spans"][1]["ms"], 12.3);
        let names: Vec<&str> = line["not_measured"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|n| n["name"].as_str())
            .collect();
        assert_eq!(names, ["daemon_start", "device_reach", "app_draw"]);
    }
}
