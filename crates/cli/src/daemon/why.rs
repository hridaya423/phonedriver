//! The last thirty seconds of each device, kept in memory for `phonedriver bug --html` (decision D218): the H.264 units the
//! device already sends, each call that ended with its reply and the screen it left, and the changed area of each
//! frame the settle measured. Nothing here is written to disk; `why` reads it and the CLI writes the one file.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use phonedriver_core::device::{AppId, ClockSample, LogRequest, VideoUnit};
use serde_json::{Value, json};
use tokio::sync::{broadcast, watch};

use super::actor::{CRASH_MARGIN, Held};
use super::rpc::RpcError;
use super::{Daemon, DeviceSource};

/// How far back the ring's video, frame measurements and the screens calls left reach. Video reaches further, to the
/// keyframe the oldest kept picture decodes from.
pub const SPAN: Duration = Duration::from_secs(30);
/// How far back the calls' words reach (D268). A call without its screen holds about 2 KB, so the most calls cost
/// about 2 MB; with the screen it left, one held 8.5 to 16 KB on the testbed's screens of 14 to 31 elements.
pub const CALL_SPAN: Duration = Duration::from_secs(600);
/// The most video bytes kept per device. The agent's encoder is capped at 8 Mbit/s with a keyframe at least every
/// 10 s, so 40 s of a screen that never stops moving is 40 MB; past this the oldest keyframe group goes.
pub const VIDEO_BYTES: usize = 48 << 20;
/// The most calls kept per device, whatever their age.
pub const CALLS: usize = 1000;
/// The most frame measurements kept per device: 30 s at 60 frames a second, with room.
const FRAMES: usize = 4096;

#[derive(Default)]
pub struct Ring(Mutex<Kept>);

#[derive(Default)]
struct Kept {
    config: Option<Arc<VideoUnit>>,
    units: VecDeque<(Instant, Arc<VideoUnit>)>,
    bytes: usize,
    calls: VecDeque<Kept1>,
    frames: VecDeque<(Instant, f32)>,
    clock: Option<watch::Receiver<Option<ClockSample>>>,
    /// The calls at the front that no longer hold the elements of the screen they left. The last call keeps them, so
    /// the screen at the end is always known.
    bare: usize,
    /// The calls on this device that are no longer kept, and when the first call on it began.
    earlier: u64,
    first: Option<Instant>,
    /// The name the device's owner gave it, and what a report calls it instead.
    named: Option<(String, String)>,
    /// A Simulator app that went to the home screen in an action with no crash report written yet, and when the
    /// action began (decision D504).
    unreported: Option<(String, Instant)>,
    /// What each call left in its session's journal, in the form `save` writes, kept as long as the calls are, so
    /// `why` can hand over the run as steps to replay (decision D275).
    steps: VecDeque<(Instant, Value)>,
}

struct Kept1 {
    began: Instant,
    ended: Instant,
    call: Value,
    /// The secrets masked in this call's reply, so that a short one (D70 remembers only those of 4 characters or
    /// more) is masked on the screens the calls after it left too.
    secrets: Vec<String>,
}

impl Ring {
    fn kept(&self) -> std::sync::MutexGuard<'_, Kept> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn unit(&self, unit: Arc<VideoUnit>) {
        self.unit_at(unit, Instant::now());
    }

    pub fn unit_at(&self, unit: Arc<VideoUnit>, at: Instant) {
        let mut k = self.kept();
        if unit.config {
            k.config = Some(unit);
            return;
        }
        if k.units.is_empty() && !unit.keyframe {
            return;
        }
        k.bytes += unit.data.len();
        k.units.push_back((at, unit));
        k.trim(at);
    }

    /// The stream started again (a new connection, or a feed that fell behind): what came before does not decode
    /// into what comes after, so it starts from the new feed's keyframe.
    pub fn restart(&self, start: &[Arc<VideoUnit>]) {
        let at = Instant::now();
        {
            let mut k = self.kept();
            if start.iter().any(|u| u.keyframe) {
                k.units.clear();
                k.bytes = 0;
            }
        }
        for u in start {
            self.unit_at(u.clone(), at);
        }
    }

    /// Where the device's clock is read, for the stream that `restart` began.
    pub fn clock(&self, clock: watch::Receiver<Option<ClockSample>>) {
        self.kept().clock = Some(clock);
    }

    /// The changed area of a frame the settle read, in square points.
    pub fn frame(&self, area: f32) {
        self.frame_at(area, Instant::now());
    }

    pub fn frame_at(&self, area: f32, at: Instant) {
        let mut k = self.kept();
        if k.frames.len() == FRAMES {
            k.frames.pop_front();
        }
        k.frames.push_back((at, area));
        k.trim(at);
    }

    pub fn call(&self, began: Instant, ended: Instant, call: Value, secrets: Vec<String>) {
        let mut k = self.kept();
        k.first.get_or_insert(began);
        if k.calls.len() == CALLS {
            k.drop_call();
        }
        k.calls.push_back(Kept1 {
            began,
            ended,
            call,
            secrets,
        });
        k.trim(ended);
    }

    /// Keeps what a report must call `device`, which outlasts its release.
    pub fn named(&self, device: &dyn phonedriver_core::device::Device) {
        self.kept().named = device
            .shared_model()
            .map(|shared| (device.info().model.clone(), shared));
    }

    /// Notes that `app`, on a Simulator, went to the home screen in the action that began at `at`, before macOS had
    /// written a crash report for it.
    pub fn went_home(&self, app: String, at: Instant) {
        self.kept().unreported = Some((app, at));
    }

    fn unreported(&self) -> Option<(String, Instant)> {
        self.kept().unreported.clone()
    }

    /// Marks the call that was running at `at` as the one that crashed `app`.
    fn crashed(&self, app: &str, what: &str, at: Instant) {
        let mut k = self.kept();
        k.unreported = None;
        if let Some(c) = k.calls.iter_mut().find(|c| c.began <= at && at <= c.ended) {
            c.call["crashed"] = json!({"app": app, "what": what});
        }
    }

    pub fn step(&self, step: Value) {
        let mut k = self.kept();
        if k.steps.len() == CALLS {
            k.steps.pop_front();
        }
        let now = Instant::now();
        k.steps.push_back((now, step));
        k.trim(now);
    }

    /// The stream stopped a span ago, so `export` would show only the group of the last keyframe from now on: the
    /// rest is let go, since no new unit will come to push it out (decision D1284).
    fn stopped(&self) {
        let mut k = self.kept();
        let last = k.units.iter().rposition(|(_, u)| u.keyframe).unwrap_or(0);
        for _ in 0..last {
            k.drop_front();
        }
    }

    pub fn video_bytes(&self) -> usize {
        self.kept().bytes
    }

    /// What the ring holds now, with times in milliseconds since the Unix epoch. `current` is when a request that
    /// the device's stream catch up was made, if it did: no picture the screen showed before then is missing.
    pub fn export(&self, current: Option<Instant>) -> Value {
        let now = Instant::now();
        let mut k = self.kept();
        k.trim(now);
        let wall = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let ms =
            |t: Instant| wall.saturating_sub(now.saturating_duration_since(t).as_millis() as u64);
        let b64 = |d: &[u8]| base64::engine::general_purpose::STANDARD.encode(d);
        let got: Vec<u64> = k.units.iter().map(|(t, _)| ms(*t)).collect();
        let pts: Vec<u64> = k.units.iter().map(|(_, u)| u.pts_us).collect();
        let clock = k
            .clock
            .as_ref()
            .and_then(|c| *c.borrow())
            .map(|c| (ms(c.sent), c.device_us));
        let timed = captured(&got, &pts, clock);
        let at = timed.clone().unwrap_or_else(|| got.clone());
        let until = current.map(|c| ms(c).saturating_sub(CAUGHT_UP_MS));
        let calls: Vec<Value> = k
            .calls
            .iter()
            .map(|c| {
                let mut v = c.call.clone();
                v["t0"] = json!(ms(c.began));
                v["t1"] = json!(ms(c.ended));
                if let Some(after) = left(&at, timed.is_some(), until, ms(c.ended)) {
                    v["after"] = after;
                }
                v
            })
            .collect();
        let units: Vec<Value> = k
            .units
            .iter()
            .zip(at.iter().zip(&got))
            .map(|((_, u), (t, got))| {
                json!({"t": t, "got": got, "pts": u.pts_us, "key": u.keyframe, "data": b64(&u.data)})
            })
            .collect();
        let frames: Vec<Value> = k
            .frames
            .iter()
            .map(|(t, a)| json!([ms(*t), a.round()]))
            .collect();
        let mut secrets: Vec<String> = k.calls.iter().flat_map(|c| c.secrets.clone()).collect();
        secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
        secrets.dedup();
        let mut calls = json!(calls);
        super::secrets::hide_value(&mut calls, &secrets);
        let mut kept = json!(k.steps.iter().map(|(_, step)| step).collect::<Vec<_>>());
        super::secrets::left_to_a_person(&mut kept, &secrets);
        let mut steps = json!(
            k.steps
                .iter()
                .zip(kept.as_array().into_iter().flatten())
                .map(|((t, _), step)| json!({"t": ms(*t), "step": step}))
                .collect::<Vec<_>>()
        );
        super::secrets::hide_value(&mut steps, &secrets);
        json!({
            "named": k.named,
            "now": wall,
            "earlier": k.earlier,
            "since": k.first.map(ms),
            "calls": calls,
            "steps": steps,
            "frames": frames,
            "video": if units.is_empty() { Value::Null } else {
                json!({"config": k.config.as_ref().map(|c| b64(&c.data)), "units": units,
                       "timed": timed.is_some(), "until": until})
            },
        })
    }
}

/// How far behind the screen the agent's encoder may be when it answers a catch-up request at once (`encodedUpTo` in
/// `Video.java`): a picture shown this long before the request may still be on its way.
const CAUGHT_UP_MS: u64 = 100;
/// How far a picture's time may be from when it arrived before its stamps are taken to count another clock, as the
/// agent judges its encoder's (`CLOCK_LIMIT_US` in `Video.java`).
const CLOCK_LIMIT_MS: i64 = 60_000;

/// When the device showed each unit, on the daemon's clock, in milliseconds: its `pts` (the device's clock when the
/// screen showed it) moved by the offset that `clock` read (when a request was sent, the device's clock in its
/// answer), and never after the unit arrived. The device read its clock after the request was sent, so a picture is
/// placed at most one round trip early and never late. Observed on the API 37 emulator under load: every picture of
/// a run arrived 555 to 772 ms after it was shown, so an offset taken from the video's own fastest picture placed
/// them all that late. `None` without a reading, or when the stamps count another clock.
fn captured(got: &[u64], pts: &[u64], clock: Option<(u64, u64)>) -> Option<Vec<u64>> {
    let (sent, device_us) = clock?;
    let offset = sent as i64 - (device_us / 1000) as i64;
    let at: Vec<i64> = pts.iter().map(|p| (p / 1000) as i64 + offset).collect();
    if at
        .iter()
        .zip(got)
        .any(|(a, g)| (a - *g as i64).abs() > CLOCK_LIMIT_MS)
    {
        return None;
    }
    Some(
        at.iter()
            .zip(got)
            .map(|(a, g)| (*a).clamp(0, *g as i64) as u64)
            .collect(),
    )
}

/// The picture of the screen a call left at `ended`: the last unit shown by then. When no later picture came and the
/// stream is not known to have caught up past `ended`, the screen may have changed since, so the picture carries how
/// much older it is than the call's end. Without the device's clock the units are placed by when they arrived, which
/// can be seconds after the screen showed them, so the picture is marked as untimed.
fn left(at: &[u64], timed: bool, until: Option<u64>, ended: u64) -> Option<Value> {
    let unit = at.iter().rposition(|t| *t <= ended)?;
    let mut after = json!({"unit": unit});
    if !timed {
        after["untimed"] = json!(true);
    } else if unit + 1 == at.len() && until.is_none_or(|u| u < ended) {
        after["older_ms"] = json!(ended - at[unit]);
    }
    Some(after)
}

impl Kept {
    fn trim(&mut self, now: Instant) {
        if let Some(cutoff) = now.checked_sub(CALL_SPAN) {
            while self.calls.front().is_some_and(|c| c.ended < cutoff) {
                self.drop_call();
            }
            while self.steps.front().is_some_and(|(t, _)| *t < cutoff) {
                self.steps.pop_front();
            }
        }
        let Some(cutoff) = now.checked_sub(SPAN) else {
            return;
        };
        while self.bare + 1 < self.calls.len() && self.calls[self.bare].ended < cutoff {
            let call = &mut self.calls[self.bare].call;
            if let Some(screen) = call.get_mut("screen").and_then(Value::as_object_mut) {
                screen.remove("elements");
            }
            self.bare += 1;
        }
        while self.frames.front().is_some_and(|(t, _)| *t < cutoff) {
            self.frames.pop_front();
        }
        let first_needed = self
            .units
            .iter()
            .rposition(|(t, u)| u.keyframe && *t <= cutoff)
            .unwrap_or(0);
        for _ in 0..first_needed {
            self.drop_front();
        }
        while self.bytes > VIDEO_BYTES {
            self.drop_front();
            while self.units.front().is_some_and(|(_, u)| !u.keyframe) {
                self.drop_front();
            }
        }
    }

    fn drop_call(&mut self) {
        if self.calls.pop_front().is_some() {
            self.earlier += 1;
            self.bare = self.bare.saturating_sub(1);
        }
    }

    fn drop_front(&mut self) {
        if let Some((_, u)) = self.units.pop_front() {
            self.bytes -= u.data.len();
        }
    }
}

/// Keeps the video of the device the actor holds, for as long as the actor lives. It reads the units the stream
/// already broadcasts to watchers and never waits on the stream or the actor.
pub async fn keep_video(ring: Arc<Ring>, mut held: watch::Receiver<Held>) {
    loop {
        let device = held.borrow().device.clone();
        let Some(device) = device else {
            let until = tokio::time::Instant::now() + SPAN;
            let mut aged = false;
            while held.borrow().device.is_none() {
                tokio::select! {
                    changed = held.changed() => if changed.is_err() {
                        return;
                    },
                    () = tokio::time::sleep_until(until), if !aged => {
                        ring.stopped();
                        aged = true;
                    }
                }
            }
            continue;
        };
        let Some(mut feed) = device.video() else {
            loop {
                if held.changed().await.is_err() {
                    return;
                }
                if !same(&held, &device) {
                    break;
                }
            }
            continue;
        };
        ring.restart(&feed.start);
        ring.clock(feed.clock.clone());
        loop {
            tokio::select! {
                unit = feed.next.recv() => match unit {
                    Ok(u) => ring.unit(u),
                    Err(broadcast::error::RecvError::Lagged(_)) => break,
                    Err(broadcast::error::RecvError::Closed) => {
                        while same(&held, &device) {
                            if held.changed().await.is_err() {
                                return;
                            }
                        }
                        break;
                    }
                },
                changed = held.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    if !same(&held, &device) {
                        break;
                    }
                }
            }
        }
    }
}

fn same(held: &watch::Receiver<Held>, device: &Arc<dyn phonedriver_core::device::Device>) -> bool {
    held.borrow()
        .device
        .as_ref()
        .is_some_and(|d| Arc::ptr_eq(d, device))
}

/// A screen as `why` keeps it: each element's bounds in points and its line as `snapshot` prints it.
pub fn screen(
    shown: &phonedriver_core::render::Rendered,
    size: phonedriver_core::geometry::Size,
) -> Value {
    let elements: Vec<Value> = shown
        .elements
        .iter()
        .map(|e| {
            let b = e.bounds;
            json!({"ref": e.r#ref.to_string(), "b": [b.x, b.y, b.w, b.h], "line": shown.line(e)})
        })
        .collect();
    let alerts: Vec<Value> = shown
        .header
        .alerts
        .iter()
        .filter_map(|a| a.title.as_deref())
        .map(|t| json!(t))
        .collect();
    let mut v = json!({"w": size.w, "h": size.h, "elements": elements});
    if !alerts.is_empty() {
        v["alerts"] = json!(alerts);
    }
    if let Some(app) = &shown.header.app {
        v["app"] = json!({"id": app.id, "name": app.name});
    }
    if let Some(d) = &shown.header.device {
        v["device"] = json!({"model": d.model, "os": d.os});
    }
    v
}

/// How long after an action `why` still waits for the report of a crash in it. Observed on an iOS 26.5 Simulator on
/// the Mac mini: the tap had answered, and macOS wrote the report 24 s after the crash.
const LATE_REPORT: Duration = Duration::from_secs(40);

async fn late_report(
    device: &dyn phonedriver_core::device::Device,
    ring: &Ring,
    app: String,
    at: Instant,
) {
    let until = tokio::time::Instant::now() + LATE_REPORT.saturating_sub(at.elapsed());
    loop {
        let asked = LogRequest {
            app: AppId(app.clone()),
            since: at.elapsed() + CRASH_MARGIN,
            crashes: true,
        };
        if let Ok(Ok(reply)) = tokio::time::timeout(LOOKUP_WAIT, device.logs(&asked)).await
            && let Some(what) = reply.crash
        {
            return ring.crashed(&app, &what, at);
        }
        if tokio::time::Instant::now() >= until {
            return;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// How long `why` waits for each thing it asks beyond the ring: the app's build, the device's name. Observed on
/// win-pc: listing every device without a limit held `why` for 250,527 ms while another emulator hung.
const LOOKUP_WAIT: Duration = Duration::from_secs(2);
/// The most lines of an action's diff kept, as the CLI prints them under its first line.
const CHANGES: usize = 8;

/// The app the kept calls were about: the one that crashed, else the one most of their screens showed.
/// Each launch step kept with the build of the app it launches, as `save` keeps it: the app under test's from the
/// lookup above, another app's by its id, once each.
async fn with_builds(out: &mut Value, device: &dyn phonedriver_core::device::Device) {
    let under = [out["app"]["id"].clone(), out["app"]["name"].clone()];
    let ours = out["build"].clone();
    let mut builds: std::collections::HashMap<String, Value> = std::collections::HashMap::new();
    let Some(steps) = out["steps"].as_array_mut() else {
        return;
    };
    for kept in steps {
        let step = &mut kept["step"];
        let action = &step["params"]["action"];
        let Some(app) = action["app"]
            .as_str()
            .filter(|_| action["kind"] == "launch")
            .map(str::to_string)
        else {
            continue;
        };
        if !builds.contains_key(&app) {
            let build = if under.iter().any(|u| u.as_str() == Some(app.as_str())) {
                ours.clone()
            } else {
                let id = phonedriver_core::device::AppId(app.clone());
                match tokio::time::timeout(LOOKUP_WAIT, device.app_build(&id)).await {
                    Ok(Ok(Some(b))) => json!(b),
                    _ => Value::Null,
                }
            };
            builds.insert(app.clone(), build);
        }
        if !builds[&app].is_null() {
            step["build"] = builds[&app].clone();
        }
    }
}

fn under_test(calls: &[Value]) -> Value {
    if let Some(app) = calls
        .iter()
        .rev()
        .find_map(|c| c["crashed"]["app"].as_str())
    {
        let name = calls
            .iter()
            .find(|c| c["screen"]["app"]["id"] == app)
            .map(|c| c["screen"]["app"]["name"].clone())
            .unwrap_or_default();
        return json!({"id": app, "name": name});
    }
    let mut seen: Vec<(&Value, usize)> = Vec::new();
    for app in calls
        .iter()
        .map(|c| &c["screen"]["app"])
        .filter(|a| a["id"].is_string())
    {
        match seen.iter_mut().find(|(a, _)| a["id"] == app["id"]) {
            Some((_, n)) => *n += 1,
            None => seen.push((app, 1)),
        }
    }
    seen.iter()
        .max_by_key(|(_, n)| *n)
        .map_or(Value::Null, |(a, _)| (*a).clone())
}

impl Daemon {
    /// Keeps a call that ended on a device, as a watcher was told it, with the screen it left (D218).
    pub(super) fn remember(
        &self,
        seen: &super::watch::Seen,
        end: &Value,
        result: &Result<Value, RpcError>,
        secrets: &[String],
    ) {
        let Some(device) = &seen.device else {
            return;
        };
        let Some(handle) = self
            .actors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(device)
            .cloned()
        else {
            return;
        };
        let mut call = json!({});
        for key in ["n", "method", "what", "ok", "lines", "code", "at"] {
            if !end[key].is_null() {
                call[key] = end[key].clone();
            }
        }
        if end["path"].is_array() {
            call["path"] = end["path"].clone();
        }
        if let Ok(v) = result {
            if end["method"] == "act" {
                let changes: Vec<String> = crate::commands::show_action(v, false)
                    .unwrap_or_default()
                    .lines()
                    .filter(|l| ["+ ", "- ", "~ "].iter().any(|p| l.starts_with(p)))
                    .take(CHANGES)
                    .map(str::to_string)
                    .collect();
                if !changes.is_empty() {
                    call["changes"] = json!(changes);
                }
            }
            for key in ["settle_ms", "settled", "changed", "crashed"] {
                if !v[key].is_null() {
                    call[key] = v[key].clone();
                }
            }
            let touches: Vec<Value> = v["steps"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|s| s["at"].is_object())
                .map(|s| s["at"].clone())
                .collect();
            if !touches.is_empty() {
                call["touches"] = json!(touches);
            }
            if v["crashed"].is_null()
                && let Some(c) = v["steps"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|s| s["crashed"].is_object())
            {
                call["crashed"] = c["crashed"].clone();
            }
        }
        if let Some((shown, size)) = handle.held.borrow().seen.clone() {
            call["screen"] = screen(&shown, size);
        }
        if !seen.remarks.is_empty() {
            call["remarks"] = json!(seen.remarks);
        }
        super::secrets::hide_value(&mut call, secrets);
        handle
            .why
            .call(seen.started, Instant::now(), call, secrets.to_vec());
    }

    /// What the daemon kept of a device's last thirty seconds, for `phonedriver bug --html`.
    pub(super) async fn why(&self, params: &Value) -> Result<Value, RpcError> {
        let id = self.resolve(params["device"].as_str()).await?;
        let handle = self
            .actors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .cloned();
        let Some(handle) = handle else {
            return Ok(json!({"device": id, "now": 0, "calls": [], "frames": [], "video": null}));
        };
        let device = handle.held.borrow().device.clone();
        let asked = Instant::now();
        let current = match &device {
            Some(d) => matches!(
                tokio::time::timeout(LOOKUP_WAIT, d.stream_current()).await,
                Ok(Some(Ok(_)))
            ),
            None => false,
        };
        if let (Some(device), Some((app, at))) = (&device, handle.why.unreported()) {
            let waiting = format!("waiting for macOS to write the crash report of {app}");
            super::progress::after_a_second(
                || waiting,
                late_report(&**device, &handle.why, app, at),
            )
            .await;
        }
        let mut out = handle.why.export(current.then_some(asked));
        let kept = out["calls"].as_array().cloned().unwrap_or_default();
        let last = kept
            .iter()
            .rev()
            .find(|c| c["screen"].is_object())
            .map(|c| c["screen"].clone())
            .unwrap_or_default();
        out["app"] = under_test(&kept);
        out["device"] = json!(id);
        let listed = if last["device"]["model"].is_string() && last["device"]["os"].is_string() {
            None
        } else {
            tokio::time::timeout(LOOKUP_WAIT, self.source.list_for(Some(&id)))
                .await
                .ok()
                .and_then(Result::ok)
                .and_then(|l| {
                    l.into_iter()
                        .find(|d| id == d.id || id.starts_with(&format!("{}+", d.id)))
                })
        };
        // A phone's listing names it as its owner did.
        out["model"] = last["device"]["model"]
            .as_str()
            .map(str::to_string)
            .or_else(|| {
                listed
                    .as_ref()
                    .filter(|_| !id.starts_with("ios:"))
                    .map(|d| d.model.clone())
            })
            .map_or(Value::Null, Value::from);
        out["os"] = last["device"]["os"]
            .as_str()
            .map(str::to_string)
            .or_else(|| listed.as_ref().and_then(|d| d.os.clone()))
            .map_or(Value::Null, Value::from);
        if let (Some(device), Some(app)) = (&device, out["app"]["id"].as_str()) {
            let app = AppId(app.to_string());
            if let Ok(Ok(Some(build))) =
                tokio::time::timeout(LOOKUP_WAIT, device.app_build(&app)).await
            {
                out["build"] = json!(build);
            }
        }
        if let Some(device) = &device {
            with_builds(&mut out, &**device).await;
        }
        out["first_change_area"] =
            json!(phonedriver_core::settle::Config::action().first_change_area);
        out["significant_area"] =
            json!(phonedriver_core::settle::Config::action().significant_area);
        let secrets = self.secrets.with(Vec::new());
        super::secrets::hide_value(&mut out, &secrets);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(key: bool, len: usize) -> Arc<VideoUnit> {
        Arc::new(VideoUnit {
            pts_us: 0,
            config: false,
            keyframe: key,
            data: vec![7; len],
        })
    }

    #[test]
    fn video_older_than_the_span_goes_from_the_front_but_the_keyframe_the_oldest_picture_needs_stays()
     {
        let ring = Ring::default();
        let t0 = Instant::now();
        let s = |n: u64| t0 + Duration::from_secs(n);
        ring.unit_at(unit(true, 10), s(0));
        ring.unit_at(unit(false, 10), s(5));
        ring.unit_at(unit(true, 10), s(10));
        ring.unit_at(unit(false, 10), s(20));
        ring.unit_at(unit(false, 10), s(41));
        let k = ring.kept();
        assert_eq!(
            k.units.len(),
            3,
            "the group of second 10 holds the picture of second 11"
        );
        assert!(k.units[0].1.keyframe);
        assert_eq!(k.bytes, 30);
    }

    #[tokio::test(start_paused = true)]
    async fn a_span_after_its_device_goes_a_ring_keeps_only_the_group_of_the_last_picture() {
        let fake = Arc::new(phonedriver_core::testing::FakeDevice::new(vec![]).streaming());
        let ring = Arc::new(Ring::default());
        let (held, seen) = watch::channel(Held {
            device: Some(fake.clone() as Arc<dyn phonedriver_core::device::Device>),
            ..Held::default()
        });
        tokio::spawn(keep_video(ring.clone(), seen));
        tokio::time::sleep(Duration::from_millis(1)).await;
        for k in 0..30 {
            fake.send_video(VideoUnit {
                pts_us: k * 1_000_000,
                config: false,
                keyframe: k % 10 == 0,
                data: vec![7; 1000],
            });
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert_eq!(ring.video_bytes(), 30_000);
        held.send_replace(Held::default());
        for _ in 0..5 {
            tokio::time::sleep(SPAN / 6).await;
            held.send_replace(Held::default());
        }
        assert_eq!(
            ring.video_bytes(),
            30_000,
            "a bug report within the span still has it"
        );
        tokio::time::sleep(SPAN / 6 + Duration::from_secs(1)).await;
        assert_eq!(ring.video_bytes(), 10_000);
        assert!(ring.kept().units[0].1.keyframe);
    }

    #[test]
    fn video_past_the_memory_bound_loses_whole_groups_from_the_front() {
        let ring = Ring::default();
        let t0 = Instant::now();
        let mb = 1 << 20;
        for i in 0..100u64 {
            ring.unit_at(unit(i % 10 == 0, mb), t0 + Duration::from_millis(i * 100));
        }
        let k = ring.kept();
        assert!(k.bytes <= VIDEO_BYTES, "{} bytes kept", k.bytes);
        assert_eq!(k.bytes, k.units.len() * mb);
        assert!(k.units[0].1.keyframe);
        assert_eq!(k.units.len(), 40);
    }

    #[test]
    fn frames_older_than_the_span_go_and_calls_older_than_ten_minutes() {
        let ring = Ring::default();
        let t0 = Instant::now();
        let s = |n: u64| t0 + Duration::from_secs(n);
        ring.call(s(0), s(1), json!({"n": 1}), Vec::new());
        ring.frame_at(500.0, s(1));
        ring.call(s(20), s(21), json!({"n": 2}), Vec::new());
        ring.frame_at(9000.0, s(32));
        ring.call(s(602), s(603), json!({"n": 3}), Vec::new());
        assert_eq!(ring.export(None)["earlier"], 1);
        let k = ring.kept();
        assert_eq!(k.calls.len(), 2);
        assert_eq!(k.calls[0].call["n"], 2);
        assert_eq!(k.frames.len(), 0);
    }

    fn pictured(i: u64) -> Value {
        json!({"n": i, "what": format!("tap \"{i}\""), "lines": [format!("tapped {i}")],
               "screen": {"w": 360, "h": 800, "elements": [{"ref": "e1", "b": [0, 0, 1, 1], "line": "x"}],
                          "app": {"id": "com.example"}}})
    }

    #[test]
    fn a_session_of_40_calls_over_90_s_keeps_every_calls_words_and_the_screens_of_the_last_30_s() {
        let ring = Ring::default();
        let now = Instant::now();
        for i in 0..40u64 {
            let ended = now - Duration::from_millis(90_000 - i * 2_250);
            ring.call(
                ended - Duration::from_millis(500),
                ended,
                pictured(i),
                Vec::new(),
            );
        }
        let out = ring.export(None);
        let calls = out["calls"].as_array().unwrap();
        assert_eq!(calls.len(), 40, "{out}");
        assert!(
            calls
                .iter()
                .all(|c| c["lines"][0].is_string() && c["screen"]["app"]["id"] == "com.example")
        );
        let screens: Vec<u64> = calls
            .iter()
            .filter(|c| c["screen"]["elements"].is_array())
            .map(|c| c["n"].as_u64().unwrap())
            .collect();
        assert_eq!(screens, (27..40).collect::<Vec<_>>());
        assert_eq!(out["earlier"], 0);
        assert_eq!(out["since"], calls[0]["t0"]);
    }

    #[test]
    fn calls_past_the_most_kept_are_counted_with_when_the_session_began() {
        let ring = Ring::default();
        let now = Instant::now();
        for i in 0..1040u64 {
            let ended = now - Duration::from_millis(60_000 - i * 50);
            ring.call(
                ended - Duration::from_millis(20),
                ended,
                pictured(i),
                Vec::new(),
            );
        }
        let out = ring.export(None);
        let calls = out["calls"].as_array().unwrap();
        assert_eq!(calls.len(), 1000);
        assert_eq!(calls[0]["n"], 40);
        assert_eq!(out["earlier"], 40);
        assert!(out["since"].as_u64().unwrap() + 1_900 < calls[0]["t0"].as_u64().unwrap());
    }

    #[test]
    fn pictures_are_placed_by_the_devices_clock_never_after_they_arrived() {
        let t = 1_795_968_000_000;
        let d = 2_000_000_000;
        let got = [t + 772, t + 1_572, t + 1_675, t + 3_000];
        let pts = [d, d + 800_000, d + 900_000, d + 3_500_000];
        assert_eq!(
            captured(&got, &pts, Some((t, d))),
            Some(vec![t, t + 800, t + 900, t + 3_000])
        );
        assert_eq!(captured(&got, &pts, None), None);
        assert_eq!(
            captured(&got, &[0, 1, 2, 3], Some((t, d))),
            None,
            "stamps on another clock are not times"
        );
    }

    #[test]
    fn a_calls_picture_is_marked_older_only_when_nothing_after_it_is_known() {
        let at = [1_000, 1_500, 2_000];
        assert_eq!(left(&at, true, None, 1_700), Some(json!({"unit": 1})));
        assert_eq!(
            left(&at, true, None, 2_300),
            Some(json!({"unit": 2, "older_ms": 300}))
        );
        assert_eq!(
            left(&at, true, Some(2_400), 2_300),
            Some(json!({"unit": 2}))
        );
        assert_eq!(left(&at, true, None, 900), None);
        assert_eq!(
            left(&at, false, None, 1_700),
            Some(json!({"unit": 1, "untimed": true}))
        );
    }

    #[test]
    fn the_app_under_test_is_the_one_that_crashed_not_the_launcher_left_in_front() {
        let testbed = json!({"id": "dev.phonedriver.testbed", "name": "phonedriver testbed"});
        let launcher = json!({"id": "com.google.android.apps.nexuslauncher"});
        let calls = [
            json!({"screen": {"app": testbed}}),
            json!({"crashed": {"app": "dev.phonedriver.testbed", "what": "x"}, "screen": {"app": launcher}}),
            json!({"screen": {"app": launcher}}),
            json!({"screen": {"app": launcher}}),
        ];
        assert_eq!(under_test(&calls), testbed);
    }

    #[test]
    fn a_stream_that_starts_without_a_keyframe_keeps_nothing_until_one_comes() {
        let ring = Ring::default();
        ring.unit(unit(false, 5));
        assert_eq!(ring.video_bytes(), 0);
        ring.unit(unit(true, 5));
        ring.unit(unit(false, 5));
        assert_eq!(ring.video_bytes(), 10);
    }
}
