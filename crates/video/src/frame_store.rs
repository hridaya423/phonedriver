//! The latest decoded frame, its change against the previous one, and stream health.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use phonedriver_core::device::FrameRef;
use phonedriver_core::geometry::Rect;
use phonedriver_core::motion::{CHANGED_LEVELS, Cells, Picture, Tracker};
use tokio::sync::watch;
use tokio::time::Instant;

/// Architecture 8: with the agent's repeat-frame setting a live stream never goes quiet for longer.
const STALL_AFTER: Duration = Duration::from_secs(1);
/// Architecture 4.6: a thumbnail sample covers 4 by 4 points and counts as changed above 12 luma levels.
const SAMPLE_POINTS: f32 = 4.0;
/// Limited-range video black is luma 16 (spike A3 measured exactly 16 over a FLAG_SECURE window).
const BLACK_LEVEL: u8 = 20;
/// Frames `after` can still give: about 2 s of a 60 Hz mirror, 4 s of the 30 Hz stream.
pub const RECENT: usize = 128;

/// A decoded picture in planar YUV 4:2:0, rows tightly packed.
#[derive(Clone)]
pub struct Frame {
    /// Assigned by `FrameStore::publish`, starting at 1.
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub(crate) y: Vec<u8>,
    pub(crate) u: Vec<u8>,
    pub(crate) v: Vec<u8>,
    /// Quarter turns clockwise still to be made before the picture is shown.
    pub(crate) turns: u8,
}

impl Frame {
    pub fn from_i420(width: u32, height: u32, y: Vec<u8>, u: Vec<u8>, v: Vec<u8>) -> Frame {
        let (w, h) = (width as usize, height as usize);
        let chroma = w.div_ceil(2) * h.div_ceil(2);
        assert_eq!(y.len(), w * h, "luma plane size");
        assert_eq!(u.len(), chroma, "U plane size");
        assert_eq!(v.len(), chroma, "V plane size");
        Frame {
            seq: 0,
            width,
            height,
            y,
            u,
            v,
            turns: 0,
        }
    }

    pub(crate) fn into_planes(self) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        (self.y, self.u, self.v)
    }

    /// Makes this frame a copy of `other` in the planes it already has.
    pub(crate) fn copy_from(&mut self, other: &Frame) {
        self.y.clone_from(&other.y);
        self.u.clone_from(&other.u);
        self.v.clone_from(&other.v);
        (self.seq, self.width, self.height, self.turns) =
            (other.seq, other.width, other.height, other.turns);
    }

    /// Marks the planes as a picture that is shown `quarters` quarter turns clockwise, without moving a pixel: one
    /// turn costs 115 ms for an iPad picture in an unoptimized build, and only a screenshot needs it.
    pub fn turned(mut self, quarters: u8) -> Frame {
        self.turns = (self.turns + quarters) % 4;
        self
    }

    /// The top-left `width` by `height` pixels, for a stream whose frame is padded past the picture. A frame that
    /// is smaller on either side is a scaled or turned picture and is kept whole.
    pub fn cropped(mut self, width: u32, height: u32) -> Frame {
        if width > self.width
            || height > self.height
            || (width, height) == (self.width, self.height)
        {
            return self;
        }
        let keep = |plane: &mut Vec<u8>, from: usize, to: usize, rows: usize| {
            for row in 1..rows {
                plane.copy_within(row * from..row * from + to, row * to);
            }
            plane.truncate(rows * to);
        };
        let (fw, w, h) = (self.width as usize, width as usize, height as usize);
        keep(&mut self.y, fw, w, h);
        keep(&mut self.u, fw.div_ceil(2), w.div_ceil(2), h.div_ceil(2));
        keep(&mut self.v, fw.div_ceil(2), w.div_ceil(2), h.div_ceil(2));
        self.width = width;
        self.height = height;
        self
    }

    /// Width and height as shown, after any pending turns.
    pub fn display_size(&self) -> (u32, u32) {
        match self.turns % 2 {
            0 => (self.width, self.height),
            _ => (self.height, self.width),
        }
    }

    /// The picture with any pending turns applied.
    pub fn upright(&self) -> std::borrow::Cow<'_, Frame> {
        if self.turns == 0 {
            return std::borrow::Cow::Borrowed(self);
        }
        let mut out = self.rotated_cw();
        for _ in 1..self.turns {
            out = out.rotated_cw();
        }
        out.seq = self.seq;
        std::borrow::Cow::Owned(out)
    }

    /// The picture turned a quarter turn clockwise: the left edge becomes the top.
    pub fn rotated_cw(&self) -> Frame {
        let turn = |src: &[u8], w: usize, h: usize| {
            let mut out = vec![0; w * h];
            for row in 0..h {
                for col in 0..w {
                    out[col * h + (h - 1 - row)] = src[row * w + col];
                }
            }
            out
        };
        let (w, h) = (self.width as usize, self.height as usize);
        Frame::from_i420(
            self.height,
            self.width,
            turn(&self.y, w, h),
            turn(&self.u, w.div_ceil(2), h.div_ceil(2)),
            turn(&self.v, w.div_ceil(2), h.div_ceil(2)),
        )
    }
}

impl std::fmt::Debug for Frame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Frame(#{} {}x{})", self.seq, self.width, self.height)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamState {
    Live,
    Stalled,
}

struct Inner {
    seq: u64,
    latest: Option<Arc<Frame>>,
    thumb: Option<Arc<Picture>>,
    last_frame: Instant,
}

pub struct FrameStore {
    density: f32,
    screen_long_pt: Option<f32>,
    inner: Mutex<Inner>,
    recent: Mutex<VecDeque<FrameRef>>,
    tx: watch::Sender<FrameRef>,
    motion: Arc<Tracker>,
    decode_errors: AtomicU64,
}

impl FrameStore {
    /// `density` is device pixels per point, from the agent's `hello`.
    pub fn new(density: f32) -> FrameStore {
        FrameStore::with_scale(density, None)
    }

    /// For a stream whose frames may be smaller than the screen: an encoder that rejects the display size
    /// encodes a downscaled picture, so pixels per point come from each frame's long side.
    pub fn fitted(screen_long_pt: f32) -> FrameStore {
        FrameStore::with_scale(1.0, Some(screen_long_pt))
    }

    fn with_scale(density: f32, screen_long_pt: Option<f32>) -> FrameStore {
        FrameStore {
            density,
            screen_long_pt,
            inner: Mutex::new(Inner {
                seq: 0,
                latest: None,
                thumb: None,
                last_frame: Instant::now(),
            }),
            recent: Mutex::new(VecDeque::with_capacity(RECENT)),
            tx: watch::Sender::new(FrameRef::default()),
            motion: Arc::new(Tracker::new()),
            decode_errors: AtomicU64::new(0),
        }
    }

    /// Frame pixels per screen point.
    pub fn pixels_per_point(&self, frame: &Frame) -> f32 {
        match self.screen_long_pt {
            Some(long) => frame.width.max(frame.height) as f32 / long,
            None => self.density,
        }
    }

    fn block(&self, frame: &Frame) -> usize {
        ((SAMPLE_POINTS * self.pixels_per_point(frame)).round() as usize).max(1)
    }

    fn thumb(&self, frame: &Frame) -> Picture {
        let (w, h) = (frame.width as usize, frame.height as usize);
        let b = self.block(frame);
        let (shown_w, shown_h) = match frame.turns % 2 {
            0 => (w, h),
            _ => (h, w),
        };
        let (cols, rows) = (shown_w / b, shown_h / b);
        if w == 0 || h == 0 || cols == 0 || rows == 0 {
            return Picture {
                luma: Vec::new(),
                cols,
                rows,
                sample_pt: b as f32 / self.pixels_per_point(frame),
            };
        }
        let area = (b * b) as u32;
        let mut sums = vec![0u32; cols * rows];
        let y = &frame.y;
        match frame.turns {
            0 => {
                for (row, line) in y.chunks_exact(w).take(rows * b).enumerate() {
                    let out = &mut sums[(row / b) * cols..(row / b + 1) * cols];
                    for (sum, block) in out.iter_mut().zip(line.chunks_exact(b)) {
                        *sum += block.iter().map(|&p| p as u32).sum::<u32>();
                    }
                }
            }
            turns => {
                let row_sum = |row: usize, col: usize| {
                    let start = row * w + col;
                    y[start..start + b].iter().map(|&p| p as u32).sum::<u32>()
                };
                for ty in 0..rows {
                    for tx in 0..cols {
                        sums[ty * cols + tx] = (0..b)
                            .map(|d| match turns {
                                1 => row_sum(h - 1 - (tx * b + d), ty * b),
                                2 => row_sum(h - 1 - (ty * b + d), w - (tx + 1) * b),
                                _ => row_sum(tx * b + d, w - (ty + 1) * b),
                            })
                            .sum();
                    }
                }
            }
        }
        Picture {
            luma: sums.into_iter().map(|sum| (sum / area) as u8).collect(),
            cols,
            rows,
            sample_pt: b as f32 / self.pixels_per_point(frame),
        }
    }

    fn change(
        previous: &Picture,
        now: &Picture,
        shown_pt: (f32, f32),
    ) -> (f32, Option<Rect>, Option<Cells>) {
        if previous.cols != now.cols || previous.rows != now.rows {
            let (w, h) = shown_pt;
            return (
                w * h,
                Some(Rect {
                    x: 0.0,
                    y: 0.0,
                    w,
                    h,
                }),
                None,
            );
        }
        let mut cells = Cells::new(now.cols, now.rows, now.sample_pt);
        let (mut count, mut min_c, mut max_c, mut min_r, mut max_r) =
            (0usize, usize::MAX, 0usize, usize::MAX, 0usize);
        for (i, (&was, &is)) in previous.luma.iter().zip(&now.luma).enumerate() {
            if was.abs_diff(is) > CHANGED_LEVELS {
                let (r, c) = (i / now.cols, i % now.cols);
                count += 1;
                cells.set(c, r);
                min_c = min_c.min(c);
                max_c = max_c.max(c);
                min_r = min_r.min(r);
                max_r = max_r.max(r);
            }
        }
        if count == 0 {
            return (0.0, None, Some(cells));
        }
        let s = now.sample_pt;
        (
            count as f32 * s * s,
            Some(Rect {
                x: min_c as f32 * s,
                y: min_r as f32 * s,
                w: (max_c - min_c + 1) as f32 * s,
                h: (max_r - min_r + 1) as f32 * s,
            }),
            Some(cells),
        )
    }

    /// Stores `frame` as the latest, numbers it, and tells subscribers how much of the screen changed.
    /// The first frame, having nothing to compare with, reports no change.
    pub fn publish(&self, frame: Frame) -> FrameRef {
        self.publish_shown(frame, None, None)
    }

    /// Publishes a frame the device showed no later than `shown_by`, on this computer's clock, and at `device_us` on
    /// its own.
    pub fn publish_shown(
        &self,
        mut frame: Frame,
        shown_by: Option<std::time::Instant>,
        device_us: Option<u64>,
    ) -> FrameRef {
        let thumb = Arc::new(self.thumb(&frame));
        let ppp = self.pixels_per_point(&frame);
        let (shown_w, shown_h) = frame.display_size();
        let shown_pt = (shown_w as f32 / ppp, shown_h as f32 / ppp);
        let (seq, previous) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.seq += 1;
            frame.seq = inner.seq;
            inner.latest = Some(Arc::new(frame));
            inner.last_frame = Instant::now();
            (inner.seq, inner.thumb.replace(thumb.clone()))
        };
        let (changed_area_pt2, changed_box, cells) = match &previous {
            Some(previous) => Self::change(previous, &thumb, shown_pt),
            None => (0.0, None, None),
        };
        let r = FrameRef {
            seq,
            shown_by,
            device_us,
            changed_area_pt2,
            changed_box,
        };
        self.motion.show(thumb);
        if let Some(cells) = cells {
            self.motion.observe(&cells);
        }
        {
            let mut recent = self.recent.lock().unwrap_or_else(|e| e.into_inner());
            if recent.len() == RECENT {
                recent.pop_front();
            }
            if recent.back().is_some_and(|last| last.seq > r.seq) {
                let idx = recent.partition_point(|f| f.seq < r.seq);
                recent.insert(idx, r);
            } else {
                recent.push_back(r);
            }
        }
        self.tx.send_replace(r);
        r
    }

    /// What this stream shows moving by itself. It has seen each frame before the frame's `FrameRef` is sent.
    pub fn motion(&self) -> Arc<Tracker> {
        self.motion.clone()
    }

    /// A receiver that always holds the newest `FrameRef`; intermediate ones are skipped, and `after` has them.
    pub fn subscribe(&self) -> watch::Receiver<FrameRef> {
        self.tx.subscribe()
    }

    /// The frames published after the one numbered `seq`, oldest first, of the newest `RECENT` published.
    pub fn after(&self, seq: u64) -> Vec<FrameRef> {
        let recent = self.recent.lock().unwrap_or_else(|e| e.into_inner());
        let from = recent.partition_point(|f| f.seq <= seq);
        recent.range(from..).copied().collect()
    }

    pub fn latest(&self) -> Option<Arc<Frame>> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .latest
            .clone()
    }

    pub fn state(&self) -> StreamState {
        let last = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_frame;
        if last.elapsed() > STALL_AFTER {
            StreamState::Stalled
        } else {
            StreamState::Live
        }
    }

    /// True when the newest frame is black everywhere inside `region` (points): what a `FLAG_SECURE` window looks like.
    /// False when there is no frame or the region covers no thumbnail sample.
    pub fn region_is_black(&self, region: Rect) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(thumb) = &inner.thumb else {
            return false;
        };
        let s = thumb.sample_pt;
        let col = |pt: f32| ((pt / s).max(0.0) as usize).min(thumb.cols);
        let row = |pt: f32| ((pt / s).max(0.0) as usize).min(thumb.rows);
        let (c0, c1) = (col(region.x), col(region.x + region.w));
        let (r0, r1) = (row(region.y), row(region.y + region.h));
        if c0 >= c1 || r0 >= r1 {
            return false;
        }
        (r0..r1).all(|r| (c0..c1).all(|c| thumb.luma[r * thumb.cols + c] <= BLACK_LEVEL))
    }

    pub fn record_decode_error(&self) {
        self.decode_errors.fetch_add(1, Ordering::Relaxed);
    }

    pub fn decode_errors(&self) -> u64 {
        self.decode_errors.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_frames_after_a_number_are_kept_in_order_while_they_are_recent() {
        let store = FrameStore::new(1.0);
        for shade in 0..(RECENT as u8 + 10) {
            store.publish(Frame::from_i420(
                8,
                8,
                vec![shade; 64],
                vec![128; 16],
                vec![128; 16],
            ));
        }
        let newest = RECENT as u64 + 10;
        let seqs = |after: u64| store.after(after).iter().map(|f| f.seq).collect::<Vec<_>>();
        assert_eq!(seqs(newest - 3), [newest - 2, newest - 1, newest]);
        assert_eq!(seqs(newest), Vec::<u64>::new());
        assert_eq!(seqs(0).first(), Some(&11));
        assert_eq!(seqs(0).len(), RECENT);
    }

    #[test]
    fn a_picture_of_odd_width_and_height_turns_without_a_panic() {
        let frame = Frame::from_i420(3, 5, (0..15).collect(), vec![1; 6], vec![2; 6]);
        let turned = frame.rotated_cw();
        assert_eq!((turned.width, turned.height), (5, 3));
        assert_eq!(turned.y[..5], [12, 9, 6, 3, 0]);
        assert_eq!((turned.u.len(), turned.v.len()), (6, 6));
    }

    /// An iPhone 13 Pro Max with Display Zoom on streams a 1136 by 2464 frame whose top-left 1125 by 2436 pixels
    /// are the screen; the rest is black.
    #[test]
    fn a_frame_padded_past_the_screen_keeps_only_its_top_left() {
        let frame = Frame::from_i420(
            5,
            3,
            (0..15).collect(),
            (20..26).collect(),
            (30..36).collect(),
        );
        let cropped = frame.clone().cropped(3, 2);
        assert_eq!((cropped.width, cropped.height), (3, 2));
        assert_eq!(cropped.y, [0, 1, 2, 5, 6, 7]);
        assert_eq!(cropped.u, [20, 21]);
        assert_eq!(cropped.v, [30, 31]);
        let wide = frame.clone().cropped(5, 2);
        assert_eq!(
            (wide.width, wide.height, &wide.y[..]),
            (5, 2, &(0..10).collect::<Vec<u8>>()[..])
        );
        for larger in [(6, 3), (5, 4), (8, 8)] {
            let kept = frame.clone().cropped(larger.0, larger.1);
            assert_eq!(
                (kept.width, kept.height, &kept.y),
                (5, 3, &frame.y),
                "{larger:?}"
            );
        }
    }

    #[test]
    fn a_quarter_turn_clockwise_moves_the_left_edge_to_the_top() {
        let frame = Frame::from_i420(
            4,
            2,
            vec![1, 2, 3, 4, 5, 6, 7, 8],
            vec![10, 20],
            vec![30, 40],
        );
        let turned = frame.rotated_cw();
        assert_eq!((turned.width, turned.height), (2, 4));
        assert_eq!(turned.y, [5, 1, 6, 2, 7, 3, 8, 4]);
        assert_eq!(turned.u, [10, 20]);
        assert_eq!(turned.v, [30, 40]);
    }

    #[test]
    fn a_turned_frame_has_the_thumbnail_and_size_of_its_upright_picture() {
        let (w, h) = (24u32, 16u32);
        let y: Vec<u8> = (0..w * h).map(|i| ((i * 7) % 251) as u8).collect();
        let (u, v) = (
            vec![90; (w * h / 4) as usize],
            vec![140; (w * h / 4) as usize],
        );
        let stored = Frame::from_i420(w, h, y, u, v);
        let store = FrameStore::new(1.0);
        let mut eager = stored.clone();
        for quarters in 1..=3u8 {
            eager = eager.rotated_cw();
            let lazy = stored.clone().turned(quarters);
            assert_eq!(lazy.display_size(), (eager.width, eager.height));
            let (a, b) = (store.thumb(&lazy), store.thumb(&eager));
            assert_eq!((a.cols, a.rows), (b.cols, b.rows), "{quarters} quarters");
            assert_eq!(a.luma, b.luma, "{quarters} quarters");
            let up = lazy.upright();
            assert_eq!(
                (up.width, up.height, &up.y),
                (eager.width, eager.height, &eager.y),
                "{quarters} quarters"
            );
        }
        let whole = stored.clone().turned(3).turned(1);
        assert_eq!(whole.display_size(), (w, h));
        assert_eq!(whole.upright().y, stored.y);
    }
}
