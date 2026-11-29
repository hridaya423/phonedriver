//! The last thirty seconds of each device, kept in memory for `phonedriver why` (decision D218): the H.264 units the
//! device already sends, each call that ended with its reply and the screen it left, and the changed area of each
//! frame the settle measured. Nothing here is written to disk; `why` reads it and the CLI writes the one file.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use phonedriver_core::device::VideoUnit;
use serde_json::{Value, json};
use tokio::sync::{broadcast, watch};

use super::actor::Held;
use super::rpc::RpcError;
use super::{Daemon, DeviceSource};

/// How far back the ring reaches. Video reaches further, to the keyframe the oldest kept picture decodes from.
pub const SPAN: Duration = Duration::from_secs(30);
/// The most video bytes kept per device. The agent's encoder is capped at 8 Mbit/s with a keyframe at least every
/// 10 s, so 40 s of a screen that never stops moving is 40 MB; past this the oldest keyframe group goes.
pub const VIDEO_BYTES: usize = 48 << 20;
/// The most calls kept per device, whatever their age.
pub const CALLS: usize = 300;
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
        if k.calls.len() == CALLS {
            k.calls.pop_front();
        }
        k.calls.push_back(Kept1 {
            began,
            ended,
            call,
            secrets,
        });
        k.trim(ended);
    }

    pub fn video_bytes(&self) -> usize {
        self.kept().bytes
    }

    /// What the ring holds now, with times in milliseconds since the Unix epoch.
    pub fn export(&self) -> Value {
        let now = Instant::now();
        let mut k = self.kept();
        k.trim(now);
        let wall = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let ms =
            |t: Instant| wall.saturating_sub(now.saturating_duration_since(t).as_millis() as u64);
        let b64 = |d: &[u8]| base64::engine::general_purpose::STANDARD.encode(d);
        let calls: Vec<Value> = k
            .calls
            .iter()
            .map(|c| {
                let mut v = c.call.clone();
                v["t0"] = json!(ms(c.began));
                v["t1"] = json!(ms(c.ended));
                v
            })
            .collect();
        let units: Vec<Value> = k
            .units
            .iter()
            .map(|(t, u)| json!({"t": ms(*t), "pts": u.pts_us, "key": u.keyframe, "data": b64(&u.data)}))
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
        json!({
            "now": wall,
            "calls": calls,
            "frames": frames,
            "video": if units.is_empty() { Value::Null } else {
                json!({"config": k.config.as_ref().map(|c| b64(&c.data)), "units": units})
            },
        })
    }
}

impl Kept {
    fn trim(&mut self, now: Instant) {
        let Some(cutoff) = now.checked_sub(SPAN) else {
            return;
        };
        while self.calls.front().is_some_and(|c| c.ended < cutoff) {
            self.calls.pop_front();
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
            if held.changed().await.is_err() {
                return;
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

/// How long `why` waits for each thing it asks beyond the ring: the app's build, the device's name. Observed on
/// win-pc: listing every device without a limit held `why` for 250,527 ms while another emulator hung.
const LOOKUP_WAIT: Duration = Duration::from_secs(2);
/// The most lines of an action's diff kept, as the CLI prints them under its first line.
const CHANGES: usize = 8;

/// The app the kept calls were about: the one that crashed, else the one most of their screens showed.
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
        for key in ["n", "method", "what", "ok", "lines", "code", "at", "path"] {
            if !end[key].is_null() {
                call[key] = end[key].clone();
            }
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
        super::secrets::hide_value(&mut call, secrets);
        handle
            .why
            .call(seen.started, Instant::now(), call, secrets.to_vec());
    }

    /// What the daemon kept of a device's last thirty seconds, for `phonedriver why`.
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
        let mut out = handle.why.export();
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
        out["model"] = last["device"]["model"]
            .as_str()
            .map(str::to_string)
            .or_else(|| listed.as_ref().map(|d| d.model.clone()))
            .map_or(Value::Null, Value::from);
        out["os"] = last["device"]["os"]
            .as_str()
            .map(str::to_string)
            .or_else(|| listed.as_ref().and_then(|d| d.os.clone()))
            .map_or(Value::Null, Value::from);
        if let (Some(device), Some(app)) = (device, out["app"]["id"].as_str()) {
            let app = phonedriver_core::device::AppId(app.to_string());
            if let Ok(Ok(Some(build))) =
                tokio::time::timeout(LOOKUP_WAIT, device.app_build(&app)).await
            {
                out["build"] = json!(build);
            }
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
    fn calls_and_frames_older_than_the_span_go() {
        let ring = Ring::default();
        let t0 = Instant::now();
        let s = |n: u64| t0 + Duration::from_secs(n);
        ring.call(s(0), s(1), json!({"n": 1}), Vec::new());
        ring.frame_at(500.0, s(1));
        ring.call(s(20), s(21), json!({"n": 2}), Vec::new());
        ring.frame_at(9000.0, s(32));
        let k = ring.kept();
        assert_eq!(k.calls.len(), 1);
        assert_eq!(k.calls[0].call["n"], 2);
        assert_eq!(k.frames.len(), 1);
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
