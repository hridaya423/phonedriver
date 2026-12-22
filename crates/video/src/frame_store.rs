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
        let picture = |luma| Picture {
            luma,
            cols,
            rows,
            sample_pt: b as f32 / self.pixels_per_point(frame),
        };
        if w == 0 || h == 0 || cols == 0 || rows == 0 {
            return picture(Vec::new());
        }
        picture(samples(&frame.y, w, h, b, frame.turns, cols, rows))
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

/// The mean luma of each sample of `y`, `cols` by `rows` of them, in the order the picture is shown. A sample is a
/// `b` by `b` square of stored pixels however the frame is turned, so all four turns take one scan of `y` and differ
/// only in which sample each block sum lands on: a turn by a quarter makes the stored rows the shown columns.
fn samples(y: &[u8], w: usize, h: usize, b: usize, turns: u8, cols: usize, rows: usize) -> Vec<u8> {
    let blocks = (h / b, w / b);
    let from = match turns {
        1 => (h % b, 0),
        2 => (h % b, w % b),
        3 => (0, w % b),
        _ => (0, 0),
    };
    let mut luma = vec![0; cols * rows];
    let at = |br: usize, c: usize| match turns {
        1 => c * cols + (blocks.0 - 1 - br),
        2 => (blocks.0 - 1 - br) * cols + (blocks.1 - 1 - c),
        3 => (blocks.1 - 1 - c) * cols + br,
        _ => br * cols + c,
    };
    match b {
        1 => block_luma::<1>(y, w, blocks, from, &mut luma, &at),
        2 => block_luma::<2>(y, w, blocks, from, &mut luma, &at),
        3 => block_luma::<3>(y, w, blocks, from, &mut luma, &at),
        4 => block_luma::<4>(y, w, blocks, from, &mut luma, &at),
        5 => block_luma::<5>(y, w, blocks, from, &mut luma, &at),
        6 => block_luma::<6>(y, w, blocks, from, &mut luma, &at),
        7 => block_luma::<7>(y, w, blocks, from, &mut luma, &at),
        8 => block_luma::<8>(y, w, blocks, from, &mut luma, &at),
        9 => block_luma::<9>(y, w, blocks, from, &mut luma, &at),
        10 => block_luma::<10>(y, w, blocks, from, &mut luma, &at),
        11 => block_luma::<11>(y, w, blocks, from, &mut luma, &at),
        12 => block_luma::<12>(y, w, blocks, from, &mut luma, &at),
        13 => block_luma::<13>(y, w, blocks, from, &mut luma, &at),
        14 => block_luma::<14>(y, w, blocks, from, &mut luma, &at),
        15 => block_luma::<15>(y, w, blocks, from, &mut luma, &at),
        16 => block_luma::<16>(y, w, blocks, from, &mut luma, &at),
        _ => block_luma_any(y, w, b, blocks, from, &mut luma, &at),
    }
    luma
}

/// Sums every block of `B` by `B` pixels in the band `blocks` and `from` name, one block row after another, and
/// writes each mean to the sample `at` gives it. `B` is at most 16, so a block's sum stays inside `u16` and the
/// compiler divides by `B * B` with a multiply.
fn block_luma<const B: usize>(
    y: &[u8],
    w: usize,
    blocks: (usize, usize),
    from: (usize, usize),
    luma: &mut [u8],
    at: &impl Fn(usize, usize) -> usize,
) {
    let (block_rows, block_cols) = blocks;
    let (row_from, col_from) = from;
    let band = col_from..col_from + block_cols * B;
    let area = (B * B) as u16;
    let mut sums = vec![0u16; block_cols];
    let mut lines = y[row_from * w..(row_from + block_rows * B) * w].chunks_exact(w);
    for br in 0..block_rows {
        sums.fill(0);
        for _ in 0..B {
            let Some(line) = lines.next() else { return };
            let squares = line[band.clone()].as_chunks::<B>().0;
            for (sum, block) in sums.iter_mut().zip(squares) {
                *sum += block.iter().map(|&p| u16::from(p)).sum::<u16>();
            }
        }
        for (c, sum) in sums.iter().enumerate() {
            luma[at(br, c)] = (sum / area) as u8;
        }
    }
}

/// `block_luma` for a block wider than 16 pixels, whose sums no longer fit `u16`.
fn block_luma_any(
    y: &[u8],
    w: usize,
    b: usize,
    blocks: (usize, usize),
    from: (usize, usize),
    luma: &mut [u8],
    at: &impl Fn(usize, usize) -> usize,
) {
    let (block_rows, block_cols) = blocks;
    let (row_from, col_from) = from;
    let band = col_from..col_from + block_cols * b;
    let area = (b * b) as u32;
    let mut sums = vec![0u32; block_cols];
    let mut lines = y[row_from * w..(row_from + block_rows * b) * w].chunks_exact(w);
    for br in 0..block_rows {
        sums.fill(0);
        for _ in 0..b {
            let Some(line) = lines.next() else { return };
            let squares = line[band.clone()].chunks_exact(b);
            for (sum, block) in sums.iter_mut().zip(squares) {
                *sum = sum.wrapping_add(block.iter().map(|&p| u32::from(p)).sum::<u32>());
            }
        }
        for (c, sum) in sums.iter().enumerate() {
            luma[at(br, c)] = (sum / area) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame of `w` by `h` pixels whose luma is noise, `salt` giving a picture of its own, so no block's mean is a
    /// constant by accident and two salts rarely agree on one.
    fn frame_of(w: u32, h: u32, salt: u32) -> Frame {
        let (wu, hu) = (w as usize, h as usize);
        let seed = 2_654_435_761u32 ^ salt.wrapping_mul(0x9E37_79B9);
        let y = (0..wu * hu)
            .map(|i| ((i as u32).wrapping_mul(seed) >> 13) as u8)
            .collect();
        let chroma = wu.div_ceil(2) * hu.div_ceil(2);
        Frame::from_i420(w, h, y, vec![100; chroma], vec![150; chroma])
    }

    /// Each sample's mean taken the slow way: the picture turned upright first, then every block summed as a plain
    /// square of pixels, which is what a sample claims to be.
    fn upright_samples(frame: &Frame, ppp: f32) -> Picture {
        let b = ((SAMPLE_POINTS * ppp).round() as usize).max(1);
        let up = frame.upright();
        let (w, h) = (up.width as usize, up.height as usize);
        let (cols, rows) = (w / b, h / b);
        let mut luma = vec![0u8; cols * rows];
        for r in 0..rows {
            for c in 0..cols {
                let mut sum = 0u32;
                for row in r * b..(r + 1) * b {
                    for col in c * b..(c + 1) * b {
                        sum += u32::from(up.y[row * w + col]);
                    }
                }
                luma[r * cols + c] = (sum / (b * b) as u32) as u8;
            }
        }
        Picture {
            luma,
            cols,
            rows,
            sample_pt: b as f32 / ppp,
        }
    }

    /// The samples of `now` that differ from `before`, counted, and the box around them as columns and rows.
    fn changed_samples(
        before: &Picture,
        now: &Picture,
    ) -> (usize, Option<(usize, usize, usize, usize)>) {
        assert_eq!((before.cols, before.rows), (now.cols, now.rows));
        let (mut count, mut bounds) = (0, None);
        for r in 0..now.rows {
            for c in 0..now.cols {
                let i = r * now.cols + c;
                if before.luma[i].abs_diff(now.luma[i]) > CHANGED_LEVELS {
                    count += 1;
                    let (c0, r0, c1, r1) = bounds.unwrap_or((c, r, c, r));
                    bounds = Some((c0.min(c), r0.min(r), c1.max(c), r1.max(r)));
                }
            }
        }
        (count, bounds)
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

    #[test]
    fn a_thumbnail_is_the_mean_of_each_block_of_the_upright_picture() {
        let dims = [
            (1u32, 1u32),
            (2, 3),
            (7, 5),
            (13, 7),
            (23, 15),
            (24, 16),
            (25, 17),
            (37, 29),
            (64, 64),
            (99, 101),
        ];
        let densities = [0.25f32, 1.0, 2.0, 2.625, 3.0, 4.0, 4.25];
        for (w, h) in dims {
            let frame = frame_of(w, h, 7);
            for density in densities {
                let fitted = w.max(h) as f32 / 480.0;
                let stores = [
                    (FrameStore::new(density), density),
                    (FrameStore::fitted(480.0), fitted),
                ];
                for (store, ppp) in stores {
                    for turns in 0..4u8 {
                        let turned = frame.clone().turned(turns);
                        let want = upright_samples(&turned, ppp);
                        let got = store.thumb(&turned);
                        let at = format!("{w}x{h} at {ppp} px/pt, {turns} quarters");
                        assert_eq!((got.cols, got.rows), (want.cols, want.rows), "{at}");
                        assert_eq!(got.sample_pt.to_bits(), want.sample_pt.to_bits(), "{at}");
                        assert_eq!(got.luma, want.luma, "{at}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_publish_reports_the_samples_that_differ_from_the_frame_before() {
        let dims = [(24u32, 16u32), (25, 17), (23, 15), (37, 29), (99, 101)];
        for (w, h) in dims {
            let first = frame_of(w, h, 3);
            let mut part = first.clone();
            for row in 0..h as usize / 3 {
                for col in 0..(w as usize / 2).max(1) {
                    part.y[row * w as usize + col] = 20;
                }
            }
            let mut bright = first.clone();
            bright.y.iter_mut().for_each(|p| *p = 255);
            for density in [1.0f32, 2.625, 4.0] {
                for turns in 0..4u8 {
                    for (which, other) in [("part", &part), ("bright", &bright)] {
                        let at = format!("{w}x{h} at {density} px/pt, {turns} quarters, {which}");
                        let store = FrameStore::new(density);
                        let opening = store.publish(first.clone().turned(turns));
                        assert_eq!((opening.seq, opening.changed_area_pt2), (1, 0.0), "{at}");
                        assert_eq!(opening.changed_box, None, "{at}");
                        let same = store.publish(first.clone().turned(turns));
                        assert_eq!((same.seq, same.changed_area_pt2), (2, 0.0), "{at}");
                        assert_eq!(same.changed_box, None, "{at}");
                        let was = upright_samples(&first.clone().turned(turns), density);
                        let is = upright_samples(&other.clone().turned(turns), density);
                        let (count, bounds) = changed_samples(&was, &is);
                        if which == "bright" {
                            assert_eq!(count, is.cols * is.rows, "{at} left a sample as it was");
                        }
                        let s = is.sample_pt;
                        let published = store.publish(other.clone().turned(turns));
                        assert_eq!(published.seq, 3, "{at}");
                        assert_eq!(published.changed_area_pt2, count as f32 * s * s, "{at}");
                        let want = bounds.map(|(c0, r0, c1, r1)| Rect {
                            x: c0 as f32 * s,
                            y: r0 as f32 * s,
                            w: (c1 - c0 + 1) as f32 * s,
                            h: (r1 - r0 + 1) as f32 * s,
                        });
                        assert_eq!(published.changed_box, want, "{at}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_picture_that_changed_size_counts_as_the_whole_screen_and_an_empty_one_as_nothing() {
        let empty = Picture {
            luma: Vec::new(),
            cols: 0,
            rows: 0,
            sample_pt: 4.0,
        };
        let (area, boxed, cells) = FrameStore::change(&empty, &empty, (10.0, 20.0));
        assert_eq!((area, boxed), (0.0, None));
        assert_eq!(cells.map(|c| c.count()), Some(0));
        let other = Picture {
            luma: vec![0; 6],
            cols: 3,
            rows: 2,
            sample_pt: 4.0,
        };
        let (area, boxed, cells) = FrameStore::change(&empty, &other, (10.0, 20.0));
        assert_eq!(area, 200.0);
        assert_eq!(
            boxed,
            Some(Rect {
                x: 0.0,
                y: 0.0,
                w: 10.0,
                h: 20.0
            })
        );
        assert!(cells.is_none());
    }

    #[test]
    fn the_samples_a_picture_changed_are_the_ones_the_box_and_the_area_name() {
        let (cols, rows) = (7usize, 5usize);
        let before = Picture {
            luma: (0..cols * rows).map(|i| (i * 3 % 200) as u8).collect(),
            cols,
            rows,
            sample_pt: 2.0,
        };
        let mut after = before.clone();
        after.luma[2 * cols + 5] = before.luma[2 * cols + 5] + CHANGED_LEVELS + 1;
        after.luma[2 * cols + 4] = before.luma[2 * cols + 4].wrapping_sub(CHANGED_LEVELS + 1);
        let (count, bounds) = changed_samples(&before, &after);
        let (area, boxed, cells) = FrameStore::change(&before, &after, (14.0, 10.0));
        assert_eq!(count, 2);
        assert_eq!(area, 8.0);
        assert_eq!(
            boxed,
            Some(Rect {
                x: 8.0,
                y: 4.0,
                w: 4.0,
                h: 2.0
            })
        );
        let cells = cells.expect("samples");
        assert_eq!((cells.cols(), cells.rows()), (cols, rows));
        for r in 0..rows {
            for c in 0..cols {
                let i = r * cols + c;
                assert_eq!(
                    cells.get(c, r),
                    before.luma[i].abs_diff(after.luma[i]) > CHANGED_LEVELS,
                    "sample {c},{r}"
                );
            }
        }
        assert_eq!(bounds, Some((4, 2, 5, 2)));
    }
}
