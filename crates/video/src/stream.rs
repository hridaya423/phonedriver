//! The pipeline from an agent video stream to the frame store.

use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use phonedriver_core::device::{ClockSample, VideoFeed, VideoUnit};
use tokio::io::AsyncRead;
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::JoinHandle;

use crate::frame_store::FrameStore;
use crate::h264::{self, AccessUnit, CodecHeader, Decoder, WirePacket};
use crate::record::{Recorded, Recording};

/// Packets waiting for the decoder. When it is full the socket reader waits, which pushes back on the
/// agent instead of dropping inter-predicted frames the decoder needs.
const QUEUE: usize = 8;

/// What a sample added to a recording lasts until the next one says otherwise.
const FRAME_US: u64 = 16_667;
/// What the units a recording starts with last: they only bring the decoder to the picture at the start.
const CATCH_UP_US: u64 = 12;
/// How long a recording waits for the keyframe asked for at its start while other pictures keep coming, before it
/// starts from the units kept since the last keyframe instead. An encoder that honours the request sends it with the
/// next picture, and a screen that changed in the last second has one within about 100 ms (the agent repeats the
/// last frame for about a second).
const KEYFRAME_WAIT_US: u64 = 1_000_000;
/// How long after a picture the agent's encoder repeats it while the screen stands still
/// (`KEY_REPEAT_PREVIOUS_FRAME_AFTER`), and how much later than the one before each repeat is stamped.
const REPEAT_US: u64 = 100_000;
/// Units a watcher may fall behind by before it is told it lagged: about two seconds of a changing screen.
const FEED_UNITS: usize = 64;

enum Item {
    Unit(Arc<AccessUnit>),
    Barrier(u64),
}

/// A recording that has ended. `early` says why it ended before `record_stop`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stopped {
    pub recorded: Recorded,
    pub early: Option<&'static str>,
}

struct Live {
    rec: Recording,
    began: Instant,
    /// The newest picture's time stamp, and where it sits in the video, in microseconds.
    newest: Option<(u64, u64)>,
    /// Until the first keyframe after the start: the units kept from before it, and the pictures that came since,
    /// with when.
    waiting: Option<Waiting>,
}

struct Waiting {
    kept: Vec<Arc<AccessUnit>>,
    came: Vec<(Arc<AccessUnit>, u64)>,
}

impl Live {
    fn clock(&self) -> u64 {
        self.began.elapsed().as_micros() as u64
    }

    /// Adds a picture that came at `now`: the first keyframe after the start opens the file, with nothing shown
    /// before it. Without one in `KEYFRAME_WAIT_US` while pictures come, the file starts from the units kept, as it
    /// did before a keyframe was asked for.
    fn picture(&mut self, unit: &Arc<AccessUnit>, now: u64) -> io::Result<()> {
        if let Some(waiting) = &mut self.waiting {
            if unit.keyframe {
                self.waiting = None;
                self.rec.delay_start(now);
            } else if now < KEYFRAME_WAIT_US {
                waiting.came.push((unit.clone(), now));
                return Ok(());
            } else {
                self.fall_back()?;
            }
        }
        self.place(unit.pts_us, now);
        self.rec.push(unit, FRAME_US)
    }

    fn fall_back(&mut self) -> io::Result<()> {
        let Some(waiting) = self.waiting.take() else {
            return Ok(());
        };
        for unit in &waiting.kept {
            self.rec.push(unit, CATCH_UP_US)?;
        }
        for (unit, at) in &waiting.came {
            self.place(unit.pts_us, *at);
            self.rec.push(unit, FRAME_US)?;
        }
        Ok(())
    }

    /// Where a picture stamped `pts_us` and read now sits in the video: after the one before it by the gap between
    /// their stamps, and never later than now. Observed on the API 37 emulator's software encoder: the stamps ran
    /// 0.6 s ahead of the clock over 5 s (frames repeated for an idle screen are stamped 100 ms apart), so a video
    /// timed by stamps alone outlasted its recording and ran ahead of the steps file.
    fn place(&mut self, pts_us: u64, now: u64) -> u64 {
        let at = match self.newest {
            Some((pts, at)) => (at + pts_us.saturating_sub(pts)).min(now).max(at),
            None => now,
        };
        let before = self.newest.map_or(0, |(_, at)| at);
        self.rec.stretch_last(at - before);
        self.newest = Some((pts_us, at));
        at
    }
}

/// How far behind an answer's device clock a picture's stamp may be before it is taken to count another clock, as the
/// agent judges its encoder's (`CLOCK_LIMIT_US` in `Video.java`).
const CLOCK_LIMIT_US: u64 = 60_000_000;
/// The answers' clock readings a stream keeps to bound when its pictures were shown.
const REPLIES: usize = 256;

/// No later than when the device showed a picture stamped `pts_us`: when the first kept answer whose device clock had
/// gone past the stamp arrived. It compares the device's clock only with itself, so it holds whatever the rates
/// of the two clocks, a step in either, or the device's wall clock. `None` while no answer has passed the stamp, or
/// when the stamp is more than a minute behind that answer.
fn shown_by(replies: &VecDeque<ClockSample>, pts_us: u64) -> Option<Instant> {
    replies
        .iter()
        .find(|r| r.device_us > pts_us)
        .filter(|r| r.device_us - pts_us <= CLOCK_LIMIT_US)
        .map(|r| r.received)
}

/// A stamp on the clock the device's answers read, within a minute of the newest answer; `None` before any answer.
fn on_device_clock(replies: &VecDeque<ClockSample>, pts_us: u64) -> Option<u64> {
    replies
        .back()
        .filter(|r| r.device_us.abs_diff(pts_us) <= CLOCK_LIMIT_US)
        .map(|_| pts_us)
}

/// Whether the units kept show one picture: a keyframe and after it only the encoder's repeats of it. The agent asks
/// for a keyframe when the screen stops changing, so a still screen's kept units are this.
fn still(group: &[Arc<AccessUnit>]) -> bool {
    group.first().is_some_and(|unit| unit.keyframe)
        && group
            .windows(2)
            .all(|w| w[1].pts_us.checked_sub(w[0].pts_us) == Some(REPEAT_US))
}

/// What the reader keeps of the stream so a recording or a watcher can start at any moment: the parameter sets and
/// every unit since the last keyframe (the agent sends one every 10 s), which together decode to the picture now on
/// screen.
struct Tap {
    header: Option<CodecHeader>,
    config: Option<Arc<AccessUnit>>,
    group: Vec<Arc<AccessUnit>>,
    live: Option<Live>,
    ended: Option<io::Result<Stopped>>,
    feed: broadcast::Sender<Arc<VideoUnit>>,
}

impl Default for Tap {
    fn default() -> Tap {
        Tap {
            header: None,
            config: None,
            group: Vec::new(),
            live: None,
            ended: None,
            feed: broadcast::channel(FEED_UNITS).0,
        }
    }
}

fn shared(unit: &AccessUnit) -> Arc<VideoUnit> {
    Arc::new(VideoUnit {
        pts_us: unit.pts_us,
        config: unit.config,
        keyframe: unit.keyframe,
        data: unit.data.clone(),
    })
}

impl Tap {
    fn unit(&mut self, unit: &Arc<AccessUnit>) {
        if self.feed.receiver_count() > 0 {
            let _ = self.feed.send(shared(unit));
        }
        if unit.config {
            self.config = Some(unit.clone());
            self.group.clear();
        } else {
            if unit.keyframe {
                self.group.clear();
            }
            self.group.push(unit.clone());
        }
        let Some(live) = &mut self.live else { return };
        let written = if unit.config {
            live.rec.push(unit, FRAME_US)
        } else {
            let now = live.clock();
            live.picture(unit, now)
        };
        if let Err(e) = written {
            self.live = None;
            self.ended = Some(Err(e));
        }
    }

    fn end(&mut self, why: Option<&'static str>) {
        if let Some(mut live) = self.live.take() {
            let now = live.clock();
            let ignored = live
                .waiting
                .as_ref()
                .is_some_and(|w| !w.came.is_empty() && now >= KEYFRAME_WAIT_US);
            if ignored && let Err(e) = live.fall_back() {
                self.ended = Some(Err(e));
                return;
            }
            if live.waiting.take().is_some() {
                live.rec.delay_start(now);
            }
            let shown = live.newest.map_or(0, |(_, at)| at);
            live.rec.stretch_last(live.clock().saturating_sub(shown));
            self.ended = Some(live.rec.finish().map(|recorded| Stopped {
                recorded,
                early: why,
            }));
        }
    }
}

pub struct VideoStream {
    pub store: Arc<FrameStore>,
    reader: JoinHandle<()>,
    done: watch::Receiver<bool>,
    passed: watch::Receiver<u64>,
    barriers: AtomicU64,
    tap: Arc<Mutex<Tap>>,
    clock: watch::Sender<Option<ClockSample>>,
    replies: Arc<Mutex<VecDeque<ClockSample>>>,
    showing: watch::Receiver<Option<(u32, u32)>>,
}

impl VideoStream {
    /// Reads the agent's video wire format from `reader` and decodes it into a new `FrameStore`.
    pub fn spawn<R: AsyncRead + Unpin + Send + 'static>(
        mut reader: R,
        store: FrameStore,
    ) -> VideoStream {
        let store = Arc::new(store);
        let (tx, mut rx) = mpsc::channel::<Item>(QUEUE);
        let (done_tx, done) = watch::channel(false);
        let (passed_tx, passed) = watch::channel(0u64);
        let clock = watch::channel(None).0;
        let replies = Arc::new(Mutex::new(VecDeque::new()));
        let read = replies.clone();

        let decoder_store = store.clone();
        std::thread::spawn(move || {
            if let Ok(mut decoder) = Decoder::new() {
                while let Some(item) = rx.blocking_recv() {
                    match item {
                        Item::Unit(unit) => match decoder.decode(&unit.data) {
                            Ok(Some(frame)) => {
                                let (by, at) = {
                                    let replies = read.lock().unwrap_or_else(|e| e.into_inner());
                                    (
                                        shown_by(&replies, unit.pts_us),
                                        on_device_clock(&replies, unit.pts_us),
                                    )
                                };
                                decoder_store.publish_shown(frame, by, at);
                            }
                            Ok(None) => {}
                            Err(_) => decoder_store.record_decode_error(),
                        },
                        Item::Barrier(id) => {
                            passed_tx.send_replace(id);
                        }
                    }
                }
            }
            done_tx.send_replace(true);
        });

        let tap = Arc::new(Mutex::new(Tap::default()));
        let reader_tap = tap.clone();
        let (shown, showing) = watch::channel(None);
        let reader = tokio::spawn(async move {
            let lock = || reader_tap.lock().unwrap_or_else(|e| e.into_inner());
            let Ok(mut header) = h264::read_header(&mut reader).await else {
                return;
            };
            lock().header = Some(header);
            while let Ok(packet) = h264::read_packet(&mut reader).await {
                let item = match packet {
                    WirePacket::Access(unit) => {
                        if !unit.config && shown.borrow().is_none() {
                            shown.send_replace(Some((header.width, header.height)));
                        }
                        let unit = Arc::new(unit);
                        lock().unit(&unit);
                        Item::Unit(unit)
                    }
                    WirePacket::Barrier(id) => Item::Barrier(id),
                    WirePacket::Reconfigure(next) => {
                        header = next;
                        shown.send_replace(None);
                        let mut tap = lock();
                        tap.end(Some("the screen changed size or turned"));
                        tap.header = Some(header);
                        tap.config = None;
                        tap.group.clear();
                        continue;
                    }
                };
                if tx.send(item).await.is_err() {
                    break;
                }
            }
            lock().end(Some("the device's video stream ended"));
        });

        VideoStream {
            store,
            reader,
            done,
            passed,
            barriers: AtomicU64::new(0),
            tap,
            clock,
            replies,
            showing,
        }
    }

    /// Waits until the stream's header says `width` by `height` and a picture under it has come, so a recording
    /// started from here is that size from its first frame. False when the stream ended first.
    pub async fn showing(&self, width: u32, height: u32) -> bool {
        self.showing
            .clone()
            .wait_for(|s| *s == Some((width, height)))
            .await
            .is_ok()
    }

    fn tap(&self) -> std::sync::MutexGuard<'_, Tap> {
        self.tap.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Starts writing the stream to an MP4 file at `path`. On a still screen the file opens with the picture on it
    /// (see `still`); otherwise with the first keyframe that comes after this, which the caller asks the encoder for.
    /// Either way it holds no picture from before the start; see `Live::picture` for the fallback.
    pub fn record_start(&self, path: &Path) -> io::Result<()> {
        let mut tap = self.tap();
        if tap.live.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "a recording is already running",
            ));
        }
        let header = tap.header.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotConnected,
                "the video stream has not started",
            )
        })?;
        let mut rec = Recording::create(path, header.width, header.height)?;
        if let Some(config) = &tap.config {
            rec.push(config, CATCH_UP_US)?;
        }
        let still = still(&tap.group);
        if still {
            for unit in &tap.group {
                rec.push(unit, CATCH_UP_US)?;
            }
        }
        tap.ended = None;
        tap.live = Some(Live {
            rec,
            began: Instant::now(),
            newest: None,
            waiting: (!still).then(|| Waiting {
                kept: tap.group.clone(),
                came: Vec::new(),
            }),
        });
        Ok(())
    }

    /// Ends the recording and finishes its file. `None` when none was running. A recording that already ended
    /// (the screen turned, the stream stopped) is returned once, with why.
    pub fn record_stop(&self) -> io::Result<Option<Stopped>> {
        let mut tap = self.tap();
        tap.end(None);
        tap.ended.take().transpose()
    }

    /// The stream for a watcher, from the picture now on screen on. Sending to it never waits.
    pub fn feed(&self) -> VideoFeed {
        let tap = self.tap();
        VideoFeed {
            start: tap
                .config
                .iter()
                .chain(&tap.group)
                .map(|u| shared(u))
                .collect(),
            next: tap.feed.subscribe(),
            clock: self.clock.subscribe(),
        }
    }

    /// A reading of the clock the units' time stamps count, for watchers that place them on this computer's clock.
    pub fn clock(&self, sample: ClockSample) {
        self.clock.send_replace(Some(sample));
        let mut replies = self.replies.lock().unwrap_or_else(|e| e.into_inner());
        if replies.len() == REPLIES {
            replies.pop_front();
        }
        replies.push_back(sample);
    }

    pub fn recording(&self) -> bool {
        self.tap().live.is_some()
    }

    /// A number to put in a `video_barrier` request to the agent.
    pub fn next_barrier(&self) -> u64 {
        self.barriers.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// True once barrier `id` has come back through the stream, which means every packet the agent wrote before it has
    /// been decoded and shown. False when the stream ended or `limit` passed without it: a stream that still looks
    /// open but delivers nothing (a dead agent no socket has reported yet) is never caught up.
    pub async fn wait_barrier(&self, id: u64, limit: Duration) -> bool {
        let mut passed = self.passed.clone();
        tokio::time::timeout(limit, passed.wait_for(|p| *p >= id))
            .await
            .is_ok_and(|r| r.is_ok())
    }

    /// True once the stream has ended. A quiet stream is not an ended one: a static screen sends no frames.
    pub fn ended(&self) -> bool {
        *self.done.borrow()
    }

    /// Resolves once the stream has ended and every packet read has been decoded.
    pub async fn finished(&self) {
        let mut done = self.done.clone();
        let _ = done.wait_for(|d| *d).await;
    }
}

impl Drop for VideoStream {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(received: Instant, device_us: u64) -> ClockSample {
        ClockSample {
            sent: received,
            received,
            device_us,
        }
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_picture_is_shown_by_the_first_answer_whose_device_clock_had_passed_it() {
        let t = Instant::now();
        let replies: VecDeque<_> = [
            reply(t, 10_000_000),
            reply(t + ms(500), 10_500_000),
            reply(t + ms(900), 10_900_000),
        ]
        .into();
        assert_eq!(shown_by(&replies, 9_000_000), Some(t));
        assert_eq!(shown_by(&replies, 10_400_000), Some(t + ms(500)));
        assert_eq!(shown_by(&replies, 10_899_999), Some(t + ms(900)));
        assert_eq!(
            shown_by(&replies, 10_900_000),
            None,
            "no answer has gone past it yet"
        );
    }

    /// The bound never reads the device's clock as this computer's: on a device whose clock runs at half or twice
    /// this computer's rate, stalls, or jumps ahead (an emulator paused and resumed), a picture shown after an action
    /// began has a stamp past every answer that came before it, so only an answer that came after can bound it.
    #[test]
    fn a_picture_shown_after_the_action_began_is_never_bounded_before_it_whatever_the_device_clock_does()
     {
        let t = Instant::now();
        let began = t + ms(5_000);
        type DeviceClock = fn(u64) -> u64;
        let clocks: [(&str, DeviceClock); 5] = [
            ("same rate", |h| 1_000_000 + h * 1_000),
            ("half rate", |h| 1_000_000 + h * 500),
            ("twice the rate", |h| 1_000_000 + h * 2_000),
            ("stalled for 4 s", |h| {
                1_000_000 + h.min(1_000) * 1_000 + h.saturating_sub(5_000) * 1_000
            }),
            ("jumped 10 s ahead at 2 s", |h| {
                1_000_000 + h * 1_000 + if h >= 2_000 { 10_000_000 } else { 0 }
            }),
        ];
        for (name, device) in clocks {
            let replies: VecDeque<_> = (0..=100u64)
                .map(|i| i * 100)
                .map(|h| reply(t + ms(h), device(h)))
                .collect();
            for shown in (5_000..10_000u64).step_by(50) {
                if let Some(by) = shown_by(&replies, device(shown)) {
                    assert!(
                        by >= began,
                        "{name}: a picture shown at {shown} ms was bounded before the action"
                    );
                }
            }
            let before = device(500);
            assert!(
                shown_by(&replies, before).is_some_and(|by| by < began),
                "{name}: a picture shown before an answer that came before the action is before it"
            );
        }
    }

    #[test]
    fn a_stamp_on_another_clock_and_a_stream_with_no_answer_yet_bound_nothing() {
        let t = Instant::now();
        let replies: VecDeque<_> = [reply(t, 500_000_000_000)].into();
        assert_eq!(
            shown_by(&replies, 33_000),
            None,
            "an encoder counting from 0"
        );
        assert_eq!(
            shown_by(&VecDeque::new(), 33_000),
            None,
            "a new stream: a reconnect or a new daemon"
        );
    }
}
