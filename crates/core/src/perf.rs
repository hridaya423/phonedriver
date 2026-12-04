//! What an action cost the app in front: frames drawn, janky frames, the worst frame and memory (decisions D445 to
//! D448). A device gives a [`Reading`] before and after; the daemon turns the two into a [`Sample`], and a reply
//! carries one only when it is notable.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// One read of an app's frames since the last reset and its memory now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Reading {
    pub frames: u32,
    pub janky: u32,
    /// The slowest frame, in whole milliseconds, as the platform's histogram of frame times shows it.
    pub worst_ms: u32,
    /// Frames in which the app's UI thread, not the renderer, was what ran late.
    pub slow_ui: u32,
    /// The app's resident memory in kilobytes, when the device answered.
    pub memory_kb: Option<u64>,
    /// The longest a frame waited, after it was due, for the app's UI thread to begin it, in whole milliseconds on
    /// the device's own clock; `None` where the device lists no frames.
    pub stall_ms: Option<u32>,
    /// The device is an emulator or a Simulator. An Android emulator's software renderer janks at rest, so it has its
    /// own thresholds.
    pub emulator: bool,
    /// Why this device gives no frame times, where it gives none; the frame counts are then zero.
    pub frames_unread: Option<&'static str>,
    /// The share of one CPU core the app's processes used over the read, in whole percent, where the device says
    /// (decision D1150).
    pub cpu_percent: Option<u32>,
    /// The threads the app's processes run, where the device says.
    pub threads: Option<u32>,
    /// Frames the whole screen drew per second during the read, where the device counts them for the screen and not
    /// per app (an iPhone's graphics service, D1150). It says the screen was drawing; it is not the app's frame times.
    pub screen_fps: Option<u32>,
}

/// What one action did to the app, as numbers. This is what `assert perf` compares and what `--json` carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sample {
    /// The app measured, named in the reply only when it is not the one the action began in.
    pub app: String,
    #[serde(default)]
    pub named: bool,
    #[serde(default)]
    pub frames: u32,
    #[serde(default)]
    pub janky: u32,
    #[serde(default)]
    pub worst_ms: u32,
    #[serde(default)]
    pub slow_ui: u32,
    /// [`Reading::stall_ms`] of the read after the action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stall_ms: Option<u32>,
    pub mem_before_mb: Option<u32>,
    pub mem_after_mb: Option<u32>,
    #[serde(default)]
    pub emulator: bool,
    /// [`Reading::frames_unread`]. The reply's object then has no frame counts: they were not zero, they were not read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames_unread: Option<String>,
    /// [`Reading::cpu_percent`], [`Reading::threads`] and [`Reading::screen_fps`] of the read after the action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_percent: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen_fps: Option<u32>,
}

/// An emulator's action is notable when the app's UI thread ran late in at least this many frames and this percent of
/// the frames drawn, or when its memory grew by `MEMORY_MB`. An emulator draws with software on a shared host: its
/// smooth frames took 40 to 120 ms and nearly all were janky, so frame times say nothing about the app. Of 100
/// smooth taps the most the UI thread was slow in was 66 % of the frames (and 9 frames); of 20 taps that kept it
/// busy, never under 84 % (and 9 frames).
pub const SLOW_UI: (u32, u32) = (8, 75);
/// The same for a phone, which draws at its own rate for the whole window: counted on one Android 13 phone at 90 Hz,
/// the most an ordinary tap, scroll or tab switch ran late in was 11 frames (20 %), and a tap that kept the UI thread
/// busy never under 15 (24 %).
pub const PHONE_SLOW_UI: (u32, u32) = (13, 20);
pub const MEMORY_MB: u32 = 20;

fn mb(kb: u64) -> u32 {
    u32::try_from((kb + 512) / 1024).unwrap_or(u32::MAX)
}

impl Sample {
    pub fn new(app: &str, named: bool, before: &Reading, after: &Reading) -> Sample {
        Sample {
            app: app.to_string(),
            named,
            frames: after.frames,
            janky: after.janky,
            worst_ms: after.worst_ms,
            slow_ui: after.slow_ui,
            stall_ms: after.stall_ms,
            mem_before_mb: before.memory_kb.map(mb),
            mem_after_mb: after.memory_kb.map(mb),
            emulator: after.emulator,
            frames_unread: after.frames_unread.map(str::to_string),
            cpu_percent: after.cpu_percent,
            threads: after.threads,
            screen_fps: after.screen_fps,
        }
    }

    pub fn memory_growth_mb(&self) -> Option<i64> {
        Some(i64::from(self.mem_after_mb?) - i64::from(self.mem_before_mb?))
    }

    /// Whether the action hurt the app: its UI thread ran late in enough frames for this kind of device, or its
    /// memory grew by `MEMORY_MB`.
    pub fn notable(&self) -> bool {
        let (least, percent) = if self.emulator {
            SLOW_UI
        } else {
            PHONE_SLOW_UI
        };
        self.frames > 0
            && self.slow_ui >= least
            && u64::from(self.slow_ui) * 100 >= u64::from(self.frames) * u64::from(percent)
            || self
                .memory_growth_mb()
                .is_some_and(|g| g >= i64::from(MEMORY_MB))
    }

    /// `31 frames, 9 janky, 6 slow ui, worst 83 ms, memory 112 to 131 MB (+19)`, with `(com.example)` after it when the app is
    /// named.
    pub fn line(&self) -> String {
        let mut parts = Vec::new();
        if self.frames > 0 {
            parts.push(format!("{} frames", self.frames));
            parts.push(format!("{} janky", self.janky));
            if self.slow_ui > 0 {
                parts.push(format!("{} slow ui", self.slow_ui));
            }
            parts.push(format!("worst {} ms", self.worst_ms));
        }
        if let (Some(a), Some(b)) = (self.mem_before_mb, self.mem_after_mb) {
            let d = i64::from(b) - i64::from(a);
            parts.push(format!("memory {a} to {b} MB ({d:+})"));
        }
        if let Some(cpu) = self.cpu_percent {
            parts.push(format!("cpu {cpu}%"));
        }
        if let Some(threads) = self.threads {
            parts.push(format!("{threads} threads"));
        }
        if let Some(fps) = self.screen_fps {
            parts.push(format!("screen {fps} fps"));
        }
        if self.frames_unread.is_some() {
            parts.push("frame times not read".to_string());
        }
        let mut line = parts.join(", ");
        if self.named {
            line.push_str(&format!(" ({})", self.app));
        }
        line
    }

    /// The reply's `perf` field: the numbers, whether they are notable, and the line the CLI prints when they are.
    pub fn to_value(&self) -> Value {
        let mut v = serde_json::to_value(self).unwrap_or(Value::Null);
        if let (Some(_), Value::Object(fields)) = (&self.frames_unread, &mut v) {
            for count in ["frames", "janky", "worst_ms", "slow_ui"] {
                fields.remove(count);
            }
        }
        v["notable"] = json!(self.notable());
        v["line"] = json!(self.line());
        v
    }

    /// The sample in an action's reply, for `assert perf` and the like: `None` when the reply has no `perf`.
    pub fn from_reply(reply: &Value) -> Option<Sample> {
        serde_json::from_value(reply.get("perf")?.clone()).ok()
    }
}

/// What `assert perf` holds an app to: each is the most allowed.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Limits {
    /// Percent of the frames drawn that the platform called janky.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jank: Option<f32>,
    /// Percent of the frames drawn in which the app's UI thread ran late.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slow_ui: Option<f32>,
    /// The slowest frame, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worst_ms: Option<u32>,
    /// The app's resident memory, in megabytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mem_mb: Option<u32>,
    /// The share of one CPU core the app's processes used, in percent (decision D1150).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<u32>,
    /// The threads the app's processes run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads: Option<u32>,
}

/// A reading held to [`Limits`]: what each limited number was, and which went over.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Judged {
    pub within: Vec<String>,
    pub over: Vec<String>,
    /// `key=observed` for every limit.
    pub observed: Vec<String>,
}

fn short(v: f64) -> String {
    let text = format!("{v:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

impl Limits {
    pub fn is_empty(&self) -> bool {
        *self == Limits::default()
    }

    pub fn reads_frames(&self) -> bool {
        self.jank.is_some() || self.slow_ui.is_some() || self.worst_ms.is_some()
    }

    /// `jank<=5`, `mem_mb<=250` and so on, in a fixed order.
    pub fn words(&self) -> Vec<String> {
        [
            self.jank.map(|v| format!("jank<={}", short(v.into()))),
            self.slow_ui
                .map(|v| format!("slow_ui<={}", short(v.into()))),
            self.worst_ms.map(|v| format!("worst_ms<={v}")),
            self.mem_mb.map(|v| format!("mem_mb<={v}")),
            self.cpu.map(|v| format!("cpu<={v}")),
            self.threads.map(|v| format!("threads<={v}")),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// Holds `reading` to the limits. `Err` says why a limit could not be checked, which is never a pass.
    pub fn judge(&self, reading: &Reading) -> Result<Judged, String> {
        if self.reads_frames() {
            if let Some(why) = reading.frames_unread {
                return Err(format!(
                    "{why}, so no limit on frames can be checked; mem_mb can"
                ));
            }
            if reading.frames == 0 && reading.memory_kb.is_none() {
                return Err("the app has neither frames nor memory to read: is it running?".into());
            }
        }
        let mut out = Judged::default();
        let mut hold = |observed: String, was: String, limit: String, over: bool, of: String| {
            out.observed.push(observed);
            if over {
                out.over.push(format!("{was} > {limit}{of}"));
            } else {
                out.within.push(format!("{was} <= {limit}"));
            }
        };
        for (key, name, limit, count) in [
            ("jank", "jank", self.jank, reading.janky),
            ("slow_ui", "slow ui", self.slow_ui, reading.slow_ui),
        ] {
            if let Some(limit) = limit {
                let share = f64::from(count) * 100.0 / f64::from(reading.frames.max(1));
                hold(
                    format!("{key}={}", short(share)),
                    format!("{name} {}%", short(share)),
                    format!("{}%", short(limit.into())),
                    f64::from(count) * 100.0 > f64::from(limit) * f64::from(reading.frames),
                    format!(" ({count} of {} frames)", reading.frames),
                );
            }
        }
        if let Some(limit) = self.worst_ms {
            let worst = reading.worst_ms;
            hold(
                format!("worst_ms={worst}"),
                format!("worst frame {worst} ms"),
                format!("{limit} ms"),
                worst > limit,
                String::new(),
            );
        }
        if let Some(limit) = self.mem_mb {
            let Some(kb) = reading.memory_kb else {
                return Err(
                    "the device did not say how much memory the app holds: is it running?".into(),
                );
            };
            let held = mb(kb);
            hold(
                format!("mem_mb={held}"),
                format!("memory {held} MB"),
                format!("{limit} MB"),
                held > limit,
                String::new(),
            );
        }
        if let Some(limit) = self.cpu {
            let Some(cpu) = reading.cpu_percent else {
                return Err(
                    "the device did not say what share of the CPU the app uses: is it running, and is it an iPhone, iPad or Simulator?".into(),
                );
            };
            hold(
                format!("cpu={cpu}"),
                format!("cpu {cpu}%"),
                format!("{limit}%"),
                cpu > limit,
                String::new(),
            );
        }
        if let Some(limit) = self.threads {
            let Some(threads) = reading.threads else {
                return Err(
                    "the device did not say how many threads the app runs: is it running on an iPhone or iPad?"
                        .into(),
                );
            };
            hold(
                format!("threads={threads}"),
                format!("{threads} threads"),
                format!("{limit}"),
                threads > limit,
                String::new(),
            );
        }
        Ok(out)
    }
}

/// One measured action of a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub step: usize,
    pub did: String,
    pub sample: Sample,
}

/// What a session measured, in order, and how many of its actions could not be.
#[derive(Debug, Clone, Default)]
pub struct Log {
    pub entries: Vec<Entry>,
    pub unmeasured: usize,
    pub steps: usize,
    pub last_app: Option<String>,
}

impl Log {
    pub fn record(&mut self, did: &str, sample: Option<Sample>) {
        self.steps += 1;
        match sample {
            Some(sample) => {
                self.last_app = Some(sample.app.clone());
                self.entries.push(Entry {
                    step: self.steps,
                    did: did.to_string(),
                    sample,
                });
            }
            None => self.unmeasured += 1,
        }
    }

    pub fn summary(&self) -> Value {
        let notable: Vec<Value> = self
            .entries
            .iter()
            .filter(|e| e.sample.notable())
            .map(|e| {
                let mut v = e.sample.to_value();
                v["step"] = json!(e.step);
                v["did"] = json!(e.did);
                v
            })
            .collect();
        let worst = self
            .entries
            .iter()
            .filter(|e| e.sample.frames > 0)
            .max_by_key(|e| e.sample.worst_ms);
        let first = self.entries.iter().find_map(|e| e.sample.mem_before_mb);
        let last = self
            .entries
            .iter()
            .rev()
            .find_map(|e| e.sample.mem_after_mb);
        let mut out = json!({
            "measured": self.entries.len(),
            "unmeasured": self.unmeasured,
            "notable": notable,
        });
        if let Some(w) = worst {
            out["worst_ms"] = json!(w.sample.worst_ms);
            out["worst_step"] = json!(w.step);
        }
        if let Some(why) = self
            .entries
            .iter()
            .rev()
            .find_map(|e| e.sample.frames_unread.as_ref())
        {
            out["frames_unread"] = json!(why);
        }
        if let (Some(a), Some(b)) = (first, last) {
            out["mem_first_mb"] = json!(a);
            out["mem_last_mb"] = json!(b);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(frames: u32, janky: u32, worst_ms: u32, kb: u64) -> Reading {
        Reading {
            frames,
            janky,
            worst_ms,
            memory_kb: Some(kb),
            ..Reading::default()
        }
    }

    fn sample(frames: u32, janky: u32, worst_ms: u32, before_kb: u64, after_kb: u64) -> Sample {
        Sample::new(
            "com.example",
            false,
            &read(0, 0, 0, before_kb),
            &read(frames, janky, worst_ms, after_kb),
        )
    }

    fn on_emulator(frames: u32, slow_ui: u32, before_kb: u64, after_kb: u64) -> Sample {
        let after = Reading {
            slow_ui,
            emulator: true,
            ..read(frames, frames, 150, after_kb)
        };
        Sample::new("com.example", false, &read(0, 0, 0, before_kb), &after)
    }

    #[test]
    fn the_line_is_the_numbers_and_names_the_app_only_when_asked() {
        let s = sample(31, 9, 83, 114_688, 134_144);
        assert_eq!(
            s.line(),
            "31 frames, 9 janky, worst 83 ms, memory 112 to 131 MB (+19)"
        );
        let busy = Sample {
            slow_ui: 6,
            ..s.clone()
        };
        assert!(
            busy.line()
                .starts_with("31 frames, 9 janky, 6 slow ui, worst 83 ms")
        );
        let named = Sample { named: true, ..s };
        assert!(named.line().ends_with("(+19) (com.example)"));
    }

    #[test]
    fn an_emulator_is_judged_by_the_apps_own_thread_and_memory_not_by_its_software_renderers_frame_times()
     {
        let quiet = |frames, slow| on_emulator(frames, slow, 100_000, 100_000).notable();
        assert!(
            !quiet(13, 8),
            "the smooth tap with the most slow share of 13 frames"
        );
        assert!(
            !quiet(9, 6),
            "the smooth tap with the most slow share, 66 %"
        );
        assert!(!quiet(18, 9), "the smooth tap with the most slow frames");
        assert!(!quiet(5, 5), "too few frames to say");
        assert!(quiet(13, 11), "the janky tap with the least share, 84 %");
        assert!(quiet(9, 9), "the janky tap with the fewest frames");
        assert!(quiet(19, 19));
        assert!(on_emulator(10, 1, 100_000, 125_000).notable());
        assert!(!on_emulator(0, 0, 100_000, 100_000).notable());
    }

    #[test]
    fn a_phone_is_judged_by_how_many_frames_the_apps_thread_ran_late_in() {
        let on_phone = |frames, slow_ui, before_kb, after_kb| {
            let after = Reading {
                slow_ui,
                ..read(frames, slow_ui, 60, after_kb)
            };
            Sample::new("com.example", false, &read(0, 0, 0, before_kb), &after).to_value()
                ["notable"]
                .clone()
        };
        let quiet = |frames, slow| on_phone(frames, slow, 150_000, 150_000);
        assert_eq!(
            quiet(54, 11),
            false,
            "the smooth tap with the most slow frames"
        );
        assert_eq!(quiet(36, 1), false, "the worst tab switch");
        assert_eq!(quiet(15, 0), false, "a scroll");
        assert_eq!(
            quiet(450, 13),
            false,
            "a long action with a few late frames"
        );
        assert_eq!(
            quiet(61, 15),
            true,
            "the janky tap with the fewest slow frames"
        );
        assert_eq!(quiet(66, 21), true);
        assert_eq!(on_phone(15, 0, 150_000, 175_000), true, "memory");
    }

    #[test]
    fn a_device_with_no_frame_times_says_so_and_its_reply_holds_no_frame_counts() {
        let why = "this device keeps no frame times per app";
        let after = Reading {
            emulator: true,
            frames_unread: Some(why),
            ..read(0, 0, 0, 67_584)
        };
        let s = Sample::new("com.example", false, &read(0, 0, 0, 40_960), &after);
        let v = s.to_value();
        for absent in ["frames", "janky", "worst_ms", "slow_ui"] {
            assert!(v.get(absent).is_none(), "{absent} was not read: {v}");
        }
        assert_eq!(v["notable"], true, "26 MB more");
        assert_eq!(v["line"], "memory 40 to 66 MB (+26), frame times not read");
        assert_eq!(v["frames_unread"], why);
        assert_eq!(Sample::from_reply(&json!({"perf": v})), Some(s.clone()));
        let mut log = Log::default();
        log.record("tap Grow", Some(s));
        assert_eq!(log.summary()["frames_unread"], why);
        let mut read_all = Log::default();
        read_all.record("tap Smooth", Some(on_emulator(12, 2, 100_000, 100_000)));
        assert!(read_all.summary().get("frames_unread").is_none());
    }

    #[test]
    fn the_log_summarizes_what_was_measured_and_says_how_many_were_not() {
        let mut log = Log::default();
        log.record("tap Smooth", Some(on_emulator(12, 2, 100_000, 100_000)));
        log.record("tap Jank", Some(on_emulator(25, 24, 100_000, 121_000)));
        log.record("tap Next", None);
        let v = log.summary();
        assert_eq!(v["measured"], 2);
        assert_eq!(v["unmeasured"], 1);
        assert_eq!(v["notable"][0]["step"], 2);
        assert_eq!(v["worst_ms"], 150);
        assert_eq!(v["mem_first_mb"], 98);
        assert_eq!(v["mem_last_mb"], 118);
    }

    #[test]
    fn a_limit_is_met_at_its_value_and_broken_just_over_it() {
        let reading = read(1000, 50, 32, 102_400);
        let at = Limits {
            jank: Some(5.0),
            worst_ms: Some(32),
            mem_mb: Some(100),
            ..Limits::default()
        };
        assert!(at.judge(&reading).unwrap().over.is_empty());
        let under = Limits {
            jank: Some(4.9),
            worst_ms: Some(31),
            mem_mb: Some(99),
            ..Limits::default()
        };
        let judged = under.judge(&reading).unwrap();
        assert_eq!(
            judged.over,
            [
                "jank 5% > 4.9% (50 of 1000 frames)",
                "worst frame 32 ms > 31 ms",
                "memory 100 MB > 99 MB"
            ]
        );
        assert_eq!(judged.observed, ["jank=5", "worst_ms=32", "mem_mb=100"]);
        assert_eq!(under.words(), ["jank<=4.9", "worst_ms<=31", "mem_mb<=99"]);
    }

    #[test]
    fn an_app_with_nothing_to_read_never_passes_a_frame_limit() {
        let limits = Limits {
            jank: Some(100.0),
            ..Limits::default()
        };
        assert!(limits.judge(&Reading::default()).is_err());
        let idle = read(0, 0, 0, 1024);
        assert_eq!(limits.judge(&idle).unwrap().within, ["jank 0% <= 100%"]);
    }

    #[test]
    fn an_iphones_cpu_threads_and_screen_rate_are_carried_and_held_to_their_limits() {
        let phone = Reading {
            memory_kb: Some(102_400),
            cpu_percent: Some(37),
            threads: Some(21),
            screen_fps: Some(59),
            frames_unread: Some("no frame times per app"),
            ..Reading::default()
        };
        let s = Sample::new("dev.x", false, &read(0, 0, 0, 102_400), &phone);
        assert_eq!(
            s.line(),
            "memory 100 to 100 MB (+0), cpu 37%, 21 threads, screen 59 fps, frame times not read"
        );
        let v = s.to_value();
        assert_eq!(
            (
                v["cpu_percent"].clone(),
                v["threads"].clone(),
                v["screen_fps"].clone()
            ),
            (json!(37), json!(21), json!(59))
        );
        assert_eq!(Sample::from_reply(&json!({"perf": v})), Some(s));
        let quiet = Sample::new("dev.x", false, &read(0, 0, 0, 1), &read(3, 0, 9, 1)).to_value();
        assert!(
            quiet.get("cpu_percent").is_none() && quiet.get("screen_fps").is_none(),
            "{quiet}"
        );

        let at = Limits {
            cpu: Some(37),
            threads: Some(21),
            mem_mb: Some(100),
            ..Limits::default()
        };
        let judged = at.judge(&phone).unwrap();
        assert!(judged.over.is_empty(), "{judged:?}");
        assert_eq!(judged.observed, ["mem_mb=100", "cpu=37", "threads=21"]);
        let under = Limits {
            cpu: Some(36),
            threads: Some(20),
            ..Limits::default()
        };
        assert_eq!(
            under.judge(&phone).unwrap().over,
            ["cpu 37% > 36%", "21 threads > 20"]
        );
        assert_eq!(under.words(), ["cpu<=36", "threads<=20"]);
        assert!(
            !under.reads_frames(),
            "a cpu limit holds where frame times are not read"
        );
        let android = read(10, 0, 9, 1024);
        assert!(
            under
                .judge(&android)
                .unwrap_err()
                .contains("share of the CPU")
        );
    }

    #[test]
    fn a_sample_round_trips_through_a_reply() {
        let s = sample(31, 9, 83, 114_688, 134_144);
        let reply = json!({"summary": "tapped", "perf": s.to_value()});
        assert_eq!(Sample::from_reply(&reply), Some(s));
        assert_eq!(Sample::from_reply(&json!({"summary": "tapped"})), None);
    }
}
