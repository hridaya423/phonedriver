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
}
