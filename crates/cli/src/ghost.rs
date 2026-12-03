//! What `ghost` flags in what it watched while a person drove (decisions D645 to D654), and the findings file it
//! writes. A window is one step: from its touch down to the next touch, or until the screen is still.

use std::time::Duration;

use phonedriver_core::perf::Sample;
use phonedriver_core::requests::{self, Outcome, Request};
use serde_json::{Value, json};
use tokio::time::Instant;

use crate::heatmap::{RAGE_TAPS, RAGE_WITHIN_MS, SPOT_RADIUS};

/// Two requests that change something, to one address, begun this close together after one touch, are one request
/// sent twice. A page that polls repeats itself further apart than this.
const TWICE_WITHIN: Duration = Duration::from_secs(2);
const CHANGING: [&str; 4] = ["POST", "PUT", "PATCH", "DELETE"];
/// Frames late on the UI thread, and their least percent of the window's, that make a step's window a stall. D447's
/// action rule does not carry over: a window runs for seconds, so smooth frames either side dilute a share, and a few
/// frames dropped by a loaded host fill one.
const STALL: (u32, u32) = (16, 25);
pub(crate) const PATH_LEFT_OUT: &str = "(path left out)";
pub(crate) const PATHS_NOTE: &str = "paths left out: a password or code field was on screen; `logs` with `net` and `paths` shows them";
pub(crate) const HIDDEN: &str = "(path left out: a password or code was on screen)";

/// One step and what was seen while it was the newest touch.
#[derive(Debug, Clone, Default)]
pub struct Window {
    pub step: usize,
    pub did: String,
    /// Milliseconds from the start of the watching to the touch down.
    pub at_ms: u64,
    /// Where a tap or a long press landed, in points; nothing else can be dead.
    pub tap: Option<(f32, f32)>,
    /// The window ended because the screen went still, not because the person touched again.
    pub rested: bool,
    /// The element list is not what it was when the finger went down.
    pub listed_change: bool,
    /// Whether pixels are left changed, where the frames could say.
    pub drew: Option<bool>,
    /// The screen shows a text it did not show when the finger went down.
    pub new_text: bool,
    pub requests: Vec<Request>,
    pub frames: Option<Sample>,
    pub crash: Option<String>,
    /// The system's "isn't responding" dialog.
    pub stuck: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub step: usize,
    /// The last step of a finding that spans several.
    pub to: usize,
    pub did: String,
    pub kind: &'static str,
    pub detail: String,
}

impl Finding {
    fn of(w: &Window, kind: &'static str, detail: String) -> Finding {
        Finding {
            step: w.step,
            to: w.step,
            did: w.did.clone(),
            kind,
            detail,
        }
    }

    pub fn line(&self) -> String {
        let steps = if self.to == self.step {
            format!("step {}", self.step)
        } else {
            format!("steps {}-{}", self.step, self.to)
        };
        format!(
            "{steps} {}: {}: {}",
            self.did,
            self.kind.replace('_', " "),
            self.detail
        )
    }

    pub fn to_value(&self) -> Value {
        json!({"step": self.step, "to": self.to, "did": self.did, "kind": self.kind, "detail": self.detail, "line": self.line()})
    }
}

fn address(r: &Request, hide: bool) -> Option<String> {
    let shown = requests::shown(&r.url, &r.page)?;
    Some(if hide {
        format!("{} {HIDDEN}", r.method)
    } else {
        format!("{} {shown}", r.method)
    })
}

fn answer(r: &Request) -> String {
    match r.outcome {
        Outcome::Status(s) => s.to_string(),
        Outcome::Running => "no answer yet".into(),
        Outcome::Canceled => "canceled".into(),
        Outcome::Opaque(_) => "encrypted".into(),
        Outcome::Failed | Outcome::Lost(_) => "failed".into(),
    }
}

fn twice(w: &Window, hide: bool) -> Vec<Finding> {
    let mut found = Vec::new();
    let mut counted: Vec<&str> = Vec::new();
    for (i, first) in w.requests.iter().enumerate() {
        if !CHANGING.contains(&first.method.as_str()) || counted.contains(&first.id.as_str()) {
            continue;
        }
        let same: Vec<&Request> = w.requests[i..]
            .iter()
            .filter(|r| {
                r.method == first.method
                    && r.url == first.url
                    && r.outcome != Outcome::Canceled
                    && r.began.saturating_duration_since(first.began) <= TWICE_WITHIN
            })
            .collect();
        if same.len() < 2 || first.outcome == Outcome::Canceled {
            continue;
        }
        counted.extend(same.iter().map(|r| r.id.as_str()));
        let Some(what) = address(first, hide) else {
            continue;
        };
        let apart = same[same.len() - 1]
            .began
            .saturating_duration_since(first.began)
            .as_millis();
        let answers: Vec<String> = same.iter().map(|r| answer(r)).collect();
        found.push(Finding::of(
            w,
            "duplicate_request",
            format!(
                "{what} sent {} times {apart} ms apart, answered {}",
                same.len(),
                answers.join(", ")
            ),
        ));
    }
    found
}

fn unshown(w: &Window, hide: bool, now: Instant) -> Option<Finding> {
    if w.new_text || w.crash.is_some() {
        return None;
    }
    let failed: Vec<&Request> = w.requests.iter().filter(|r| r.failed()).collect();
    let first = failed.first()?;
    let said = if hide {
        format!("{} answered {}", address(first, true)?, answer(first))
    } else {
        first.line(now)?
    };
    let more = match failed.len() {
        1 => String::new(),
        n => format!(" (and {} more)", n - 1),
    };
    Some(Finding::of(
        w,
        "error_not_shown",
        format!("{said}{more}, and the screen added no text"),
    ))
}

fn crash_words(crash: &str, hide: bool) -> String {
    if !hide {
        return crash.to_string();
    }
    let class = crash.split(':').next().unwrap_or_default();
    let class = class.split(" at ").next().unwrap_or_default().trim();
    format!("{class} (message left out: a password or code was on screen)")
}

fn janked(f: &Sample) -> bool {
    let (least, percent) = STALL;
    f.emulator
        && f.slow_ui >= least
        && u64::from(f.slow_ui) * 100 >= u64::from(f.frames) * u64::from(percent)
}

/// What one window shows by itself. `hide` leaves addresses and crash messages out, since either can repeat what a
/// person typed into a password field, which is never read and so cannot be masked.
pub fn in_window(w: &Window, hide: bool, now: Instant) -> Vec<Finding> {
    let mut found = Vec::new();
    if let Some(crash) = &w.crash {
        found.push(Finding::of(w, "crash", crash_words(crash, hide)));
    }
    if let Some(said) = &w.stuck {
        found.push(Finding::of(w, "not_responding", format!("\"{said}\"")));
    }
    found.extend(twice(w, hide));
    if let Some(f) = w.frames.as_ref().filter(|f| janked(f)) {
        found.push(Finding::of(
            w,
            "jank",
            format!(
                "{} of {} frames late on the UI thread, worst {} ms",
                f.slow_ui, f.frames, f.worst_ms
            ),
        ));
    }
    found.extend(unshown(w, hide, now));
    found
}

fn silent(w: &Window) -> bool {
    !w.listed_change && w.requests.is_empty() && w.crash.is_none() && w.stuck.is_none()
}

fn near(a: (f32, f32), b: (f32, f32)) -> bool {
    (a.0 - b.0).hypot(a.1 - b.1) <= SPOT_RADIUS
}

fn unanswered(windows: &[Window]) -> Vec<Finding> {
    let mut found = Vec::new();
    let mut i = 0;
    while i < windows.len() {
        let first = &windows[i];
        let Some(at) = first.tap.filter(|_| silent(first)) else {
            i += 1;
            continue;
        };
        let run = windows[i..]
            .iter()
            .take_while(|w| silent(w) && w.tap.is_some_and(|p| near(p, at)))
            .count();
        let taps = &windows[i..i + run];
        let raged = taps
            .windows(RAGE_TAPS)
            .any(|w| w[RAGE_TAPS - 1].at_ms - w[0].at_ms <= RAGE_WITHIN_MS);
        if raged {
            let last = &taps[run - 1];
            let secs = (last.at_ms - first.at_ms) as f32 / 1000.0;
            found.push(Finding {
                to: last.step,
                ..Finding::of(
                    first,
                    "rage_tap",
                    format!("{run} taps in {secs:.1} s and nothing changed"),
                )
            });
        } else {
            found.extend(
                taps.iter()
                    .filter(|w| w.rested && w.drew == Some(false))
                    .map(|w| {
                        Finding::of(
                            w,
                            "dead_tap",
                            "nothing listed changed, no pixel stayed changed, no request was seen"
                                .into(),
                        )
                    }),
            );
        }
        i += run;
    }
    found
}

pub fn findings(windows: &[Window], hide: bool, now: Instant) -> Vec<Finding> {
    let mut all: Vec<Finding> = windows
        .iter()
        .flat_map(|w| in_window(w, hide, now))
        .collect();
    all.extend(unanswered(windows));
    all.sort_by_key(|f| f.step);
    all
}

pub fn report(reply: &Value, steps_file: Option<&str>) -> String {
    let found = reply["findings"].as_array().map_or(&[][..], Vec::as_slice);
    let mut out = format!(
        "# ghost: {} in {} over {} s\n",
        count(found.len(), "finding"),
        count(
            reply["steps"].as_array().map_or(0, Vec::len),
            "touched step"
        ),
        reply["watched_ms"].as_u64().unwrap_or(0) / 1000
    );
    if !found.is_empty() {
        out.push('\n');
        for f in found {
            out.push_str(&format!("- {}\n", f["line"].as_str().unwrap_or_default()));
        }
    }
    let listed = |key: &str| -> Vec<&str> {
        reply[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect()
    };
    out.push_str(&format!("\nWatched: {}.\n", listed("signals").join(", ")));
    for gap in listed("missing") {
        out.push_str(&format!("Not watched: {gap}.\n"));
    }
    if let Some(file) = steps_file {
        out.push_str(&format!("Step numbers are lines of {file}.\n"));
    }
    out
}

pub fn count(n: usize, what: &str) -> String {
    phonedriver_core::render::plural(n as u64, what)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(
        id: &str,
        method: &str,
        url: &str,
        status: u16,
        after_ms: u64,
        t: Instant,
    ) -> Request {
        Request {
            id: id.into(),
            method: method.into(),
            url: url.into(),
            page: "http://127.0.0.1:1/".into(),
            began: t + Duration::from_millis(after_ms),
            took: Some(Duration::from_millis(12)),
            outcome: Outcome::Status(status),
        }
    }

    fn tap(step: usize, label: &str, at_ms: u64) -> Window {
        Window {
            step,
            did: format!("tap \"{label}\""),
            at_ms,
            tap: Some((100.0, 100.0)),
            rested: true,
            listed_change: true,
            new_text: true,
            drew: Some(true),
            ..Window::default()
        }
    }

    fn lines(windows: &[Window], hide: bool) -> Vec<String> {
        findings(windows, hide, Instant::now())
            .iter()
            .map(Finding::line)
            .collect()
    }

    fn order(t: Instant, apart: u64) -> Vec<Request> {
        vec![
            request("1", "POST", "http://127.0.0.1:1/api/order", 200, 0, t),
            request("2", "POST", "http://127.0.0.1:1/api/order", 200, apart, t),
        ]
    }

    #[test]
    fn a_post_sent_twice_after_one_touch_is_named_with_its_step() {
        let t = Instant::now();
        let w = Window {
            requests: order(t, 3),
            ..tap(2, "Place order", 0)
        };
        assert_eq!(
            lines(&[w], false),
            [
                "step 2 tap \"Place order\": duplicate request: POST /api/order sent 2 times 3 ms apart, answered 200, 200"
            ]
        );
    }

    #[test]
    fn one_post_a_touch_two_reads_two_addresses_and_a_slow_poll_are_not_a_duplicate() {
        let t = Instant::now();
        let once = |step, at| Window {
            requests: vec![request(
                "1",
                "POST",
                "http://127.0.0.1:1/api/cart",
                200,
                0,
                t,
            )],
            ..tap(step, "Add", at)
        };
        let reads = Window {
            requests: vec![
                request("1", "GET", "http://127.0.0.1:1/api/orders", 200, 0, t),
                request("2", "GET", "http://127.0.0.1:1/api/orders", 200, 1, t),
                request("3", "POST", "http://127.0.0.1:1/api/a", 200, 2, t),
                request("4", "POST", "http://127.0.0.1:1/api/b", 200, 3, t),
                request("5", "POST", "http://127.0.0.1:1/api/poll?n=1", 200, 4, t),
                request("6", "POST", "http://127.0.0.1:1/api/poll?n=2", 200, 5, t),
            ],
            ..tap(3, "Load", 9000)
        };
        let slow = Window {
            requests: order(t, 5000),
            ..tap(4, "Wait", 20000)
        };
        assert_eq!(
            lines(&[once(1, 0), once(2, 3000), reads, slow], false),
            Vec::<String>::new()
        );
    }

    #[test]
    fn frames_late_on_the_ui_thread_are_jank_and_memory_alone_is_not() {
        let frames = |frames, slow_ui, mem: Option<u32>| Sample {
            app: "a".into(),
            named: false,
            frames,
            janky: slow_ui,
            worst_ms: 150,
            slow_ui,
            stall_ms: None,
            mem_before_mb: None,
            mem_after_mb: mem,
            emulator: true,
            frames_unread: None,
        };
        let janky = Window {
            frames: Some(frames(27, 25, None)),
            ..tap(4, "Recalculate", 0)
        };
        let smooth = Window {
            frames: Some(frames(40, 6, Some(400))),
            ..tap(5, "Smooth", 5000)
        };
        assert_eq!(
            lines(&[janky, smooth], false),
            [
                "step 4 tap \"Recalculate\": jank: 25 of 27 frames late on the UI thread, worst 150 ms"
            ]
        );
    }

    #[test]
    fn a_stall_among_many_smooth_frames_is_jank_and_a_busy_smooth_window_is_not() {
        let window = |step, frames, slow_ui| Window {
            frames: Some(Sample {
                app: "a".into(),
                named: false,
                frames,
                janky: slow_ui,
                worst_ms: 150,
                slow_ui,
                stall_ms: None,
                mem_before_mb: None,
                mem_after_mb: None,
                emulator: true,
                frames_unread: None,
            }),
            ..tap(step, "Go", step as u64 * 5000)
        };
        let flagged: Vec<usize> = findings(
            &[
                window(1, 55, 21),
                window(2, 62, 21),
                window(3, 46, 12),
                window(4, 37, 8),
                window(5, 600, 18),
                window(6, 40, 15),
                window(7, 16, 12),
            ],
            false,
            Instant::now(),
        )
        .iter()
        .map(|f| f.step)
        .collect();
        assert_eq!(flagged, [1, 2]);
    }

    #[test]
    fn a_failed_request_is_flagged_only_when_the_screen_added_no_text() {
        let t = Instant::now();
        let failed = |new_text| Window {
            requests: vec![request(
                "1",
                "POST",
                "http://127.0.0.1:1/api/address",
                422,
                0,
                t,
            )],
            new_text,
            listed_change: new_text,
            ..tap(1, "Save", 0)
        };
        assert_eq!(
            lines(&[failed(false)], false),
            [
                "step 1 tap \"Save\": error not shown: POST /api/address 422 in 12 ms, and the screen added no text"
            ]
        );
        assert_eq!(lines(&[failed(true)], false), Vec::<String>::new());
    }

    #[test]
    fn three_silent_taps_in_two_seconds_are_one_rage_tap_and_one_alone_a_dead_tap() {
        let silent = |step, at_ms, rested, drew| Window {
            listed_change: false,
            new_text: false,
            rested,
            drew,
            ..tap(step, "Help", at_ms)
        };
        let rage = [
            silent(1, 0, false, None),
            silent(2, 400, false, None),
            silent(3, 800, false, None),
            silent(4, 1200, true, Some(false)),
        ];
        assert_eq!(
            lines(&rage, false),
            ["steps 1-4 tap \"Help\": rage tap: 4 taps in 1.2 s and nothing changed"]
        );
        assert_eq!(
            lines(&[silent(1, 0, true, Some(false))], false),
            [
                "step 1 tap \"Help\": dead tap: nothing listed changed, no pixel stayed changed, no request was seen"
            ]
        );
        let drawn = silent(1, 0, true, Some(true));
        let unknown = silent(2, 5000, true, None);
        let cut_short = silent(3, 9000, false, Some(false));
        assert_eq!(
            lines(&[drawn, unknown, cut_short], false),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_swipe_that_changes_nothing_and_a_tap_that_sent_a_request_are_not_dead() {
        let t = Instant::now();
        let swipe = Window {
            tap: None,
            listed_change: false,
            drew: Some(false),
            ..tap(1, "list", 0)
        };
        let sent = Window {
            listed_change: false,
            drew: Some(false),
            new_text: false,
            requests: vec![request("1", "POST", "http://127.0.0.1:1/api/ok", 204, 0, t)],
            ..tap(2, "Quiet", 5000)
        };
        assert_eq!(lines(&[swipe, sent], false), Vec::<String>::new());
    }

    #[test]
    fn after_a_password_was_on_screen_no_address_or_crash_message_is_written() {
        let t = Instant::now();
        let secret = "hunter2pw";
        let url = format!("http://127.0.0.1:1/api/code/{secret}");
        let w = Window {
            requests: vec![
                request("1", "POST", &url, 401, 0, t),
                request("2", "POST", &url, 401, 2, t),
            ],
            new_text: false,
            crash: None,
            ..tap(1, "Check code", 0)
        };
        let crashed = Window {
            crash: Some(format!(
                "java.lang.IllegalStateException: bad code {secret} at com.example.A.b(A.java:1)"
            )),
            ..tap(2, "Check code", 5000)
        };
        let said = lines(&[w, crashed], true).join("\n");
        assert!(!said.contains(secret), "{said}");
        assert!(
            said.contains("duplicate request: POST (path left out"),
            "{said}"
        );
        assert!(
            said.contains("crash: java.lang.IllegalStateException (message left out"),
            "{said}"
        );
        assert!(
            said.contains("error not shown: POST (path left out"),
            "{said}"
        );
    }

    #[test]
    fn the_findings_file_counts_lists_and_says_what_it_did_not_watch() {
        let reply = json!({
            "steps": [{}, {}],
            "watched_ms": 31400,
            "findings": [{"line": "step 2 tap \"Pay\": jank: late"}],
            "signals": ["touches", "screen"],
            "missing": ["frame times: this device reads none"],
        });
        assert_eq!(
            report(&reply, Some("s.steps")),
            "# ghost: 1 finding in 2 touched steps over 31 s\n\n- step 2 tap \"Pay\": jank: late\n\nWatched: touches, screen.\nNot watched: frame times: this device reads none.\nStep numbers are lines of s.steps.\n"
        );
    }
}
