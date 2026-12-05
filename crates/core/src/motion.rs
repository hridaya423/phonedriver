//! Where the screen keeps moving by itself: a video, a carousel, a looping animation (architecture 4.6, decision
//! D153). A sample that changed steadily before an action is ambient, and the settle after the action looks past it.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::Instant;

use crate::geometry::{Point, Rect};

/// A sample that changes again within this long is still moving. It is the settle's own quiet period: a longer gap
/// already reads as quiet.
pub const MOVING_GAP: Duration = Duration::from_millis(250);
/// A sample that has kept moving this long before an action is ambient.
pub const AMBIENT_AFTER: Duration = Duration::from_millis(400);
/// Steady samples that add up to less area than this are left to the settle's own thresholds.
pub const MIN_REGION_AREA: f32 = 4096.0;

/// The thumbnail samples (one per 4 by 4 points) that changed in one frame against the frame before.
#[derive(Clone, PartialEq)]
pub struct Cells {
    cols: usize,
    rows: usize,
    sample_pt: f32,
    bits: Vec<u64>,
}

impl Cells {
    pub fn new(cols: usize, rows: usize, sample_pt: f32) -> Cells {
        Cells {
            cols,
            rows,
            sample_pt,
            bits: vec![0; (cols * rows).div_ceil(64)],
        }
    }

    /// The samples a rectangle in points covers.
    pub fn of_rect(cols: usize, rows: usize, sample_pt: f32, r: Rect) -> Cells {
        let mut c = Cells::new(cols, rows, sample_pt);
        c.fill(r);
        c
    }

    pub fn fill(&mut self, r: Rect) {
        let span = Span::of(self.cols, self.rows, self.sample_pt, r);
        for row in span.rows.clone() {
            for col in span.cols.clone() {
                self.set(col, row);
            }
        }
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn sample_pt(&self) -> f32 {
        self.sample_pt
    }

    pub fn set(&mut self, col: usize, row: usize) {
        let i = row * self.cols + col;
        self.bits[i / 64] |= 1 << (i % 64);
    }

    pub fn get(&self, col: usize, row: usize) -> bool {
        self.has(row * self.cols + col)
    }

    pub fn count(&self) -> usize {
        self.bits.iter().map(|w| w.count_ones() as usize).sum()
    }

    fn has(&self, i: usize) -> bool {
        self.bits[i / 64] & (1 << (i % 64)) != 0
    }

    fn ones(&self) -> impl Iterator<Item = usize> + '_ {
        self.bits.iter().enumerate().flat_map(|(w, &word)| {
            let mut word = word;
            std::iter::from_fn(move || {
                if word == 0 {
                    return None;
                }
                let bit = word.trailing_zeros() as usize;
                word &= word - 1;
                Some(w * 64 + bit)
            })
        })
    }
}

impl std::fmt::Debug for Cells {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Cells({}x{} of {}pt, {} set)",
            self.cols,
            self.rows,
            self.sample_pt,
            self.count()
        )
    }
}

/// The columns and rows of samples a rectangle in points covers, as `Cells::fill` sets them.
#[derive(Debug, Clone, PartialEq)]
struct Span {
    cols: std::ops::Range<usize>,
    rows: std::ops::Range<usize>,
    width: usize,
}

impl Span {
    fn of(cols: usize, rows: usize, sample_pt: f32, r: Rect) -> Span {
        let at = |pt: f32, end: bool, max: usize| {
            let n = pt / sample_pt;
            ((if end { n.ceil() } else { n.floor() }).max(0.0) as usize).min(max)
        };
        Span {
            cols: at(r.x, false, cols)..at(r.x + r.w, true, cols),
            rows: at(r.y, false, rows)..at(r.y + r.h, true, rows),
            width: cols,
        }
    }

    fn has(&self, i: usize) -> bool {
        self.cols.contains(&(i % self.width)) && self.rows.contains(&(i / self.width))
    }

    fn indices(&self) -> impl Iterator<Item = usize> + '_ {
        self.rows
            .clone()
            .flat_map(move |row| self.cols.clone().map(move |col| row * self.width + col))
    }
}

/// A sample counts as changed when its mean luma moves by more than this many levels (architecture 4.6).
pub const CHANGED_LEVELS: u8 = 12;

/// A frame's thumbnail: the mean luma of each sample, in rows.
#[derive(Clone, PartialEq)]
pub struct Picture {
    pub cols: usize,
    pub rows: usize,
    pub sample_pt: f32,
    pub luma: Vec<u8>,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Picture({}x{} of {}pt)",
            self.cols, self.rows, self.sample_pt
        )
    }
}

impl Picture {
    /// The area inside `region`, in square points, that differs from `before`; `None` when the screen changed size.
    pub fn differs_from(&self, before: &Picture, region: Rect) -> Option<f32> {
        let n = self.cols * self.rows;
        if (before.cols, before.rows) != (self.cols, self.rows)
            || before.luma.len() != n
            || self.luma.len() != n
        {
            return None;
        }
        let changed = Span::of(self.cols, self.rows, self.sample_pt, region)
            .indices()
            .filter(|&i| before.luma[i].abs_diff(self.luma[i]) > CHANGED_LEVELS)
            .count();
        Some(changed as f32 * self.sample_pt * self.sample_pt)
    }
}

/// What the frames drew since the last `Tracker::arm`, measured against one region (decision D222).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Drawn {
    /// Area inside the region that differs from the frame the action began on, in square points.
    pub inside_now: f32,
    /// Area inside the region that some frame since changed.
    pub inside_ever: f32,
    /// Area outside the region, and outside what was moving by itself, that some frame since changed.
    pub outside_ever: f32,
    /// How long ago a frame last changed the region.
    pub inside_quiet: Duration,
}

/// What changed in a frame outside the regions that were already moving: the area in square points and the box
/// around it, as the frame store measures a whole frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Outside {
    pub area: f32,
    pub bounds: Option<Rect>,
}

/// Samples that changed again within this long are in one run of changes.
const RUN_GAP: u32 = 250;
/// A sample that has kept changing this long, and changed just now, is ambient.
const HELD: u32 = 400;
/// An animation that sweeps (a shimmer, a marquee) changes a sample for a moment and leaves it still until the next
/// pass: a sample that had two runs within `RECUR`, the last within `REST`, is ambient too.
const REST: u32 = 2_000;
const RECUR: u32 = 4_000;
/// Ambient samples this many samples apart belong to one region.
const JOIN: usize = 2;
/// A region's mask reaches this many samples past the samples that changed, so a flat patch inside a video does not
/// read as a change when it moves.
const GROW: usize = 1;
const MAX_REGIONS: usize = 16;
/// A region whose box covers this share of the screen leaves nothing beside it to watch, and is not one. The 0.2.0
/// token audit's still testbed screens on the tablet emulator said `animating: the 1280x800 region at 0,0`: Android's
/// encoder repeats the last frame every 100 ms and redraws scattered samples across the screen as it sharpens it,
/// which reads as one sweep.
const SCREEN_SHARE: f32 = 0.9;
const NEVER: u32 = u32::MAX;
/// What the burst test compares a frame with: the busiest frame in this long before the action.
const BASELINE: u32 = 1_000;
/// The frames behind the mask must come this close together, on the median: a stream that polls (iOS before 27
/// shows a screen every 500 ms when idle) cannot show a pattern, and the mask stands down.
const SPARSE_GAP: u32 = 125;
const MIN_FRAMES: usize = 4;
/// Changes in a frame inside the regions that are more than this many times the busiest frame before the action
/// are not the ambient pattern.
const BURST: usize = 2;
/// And at least this many samples (the settle's first change threshold of 128 pt²).
const BURST_MIN: usize = 8;

fn ms(d: Duration) -> u32 {
    d.as_millis().min(NEVER as u128 - 1) as u32
}

/// Watches every frame the stream decodes and keeps the picture of what moves by itself. The frame store feeds it;
/// the actor freezes it when an action begins, and from then on reads each frame's change with the ambient regions
/// left out.
pub struct Tracker {
    origin: Instant,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    cols: usize,
    rows: usize,
    sample_pt: f32,
    last: Vec<u32>,
    prev: Vec<u32>,
    run: Vec<u32>,
    frames: std::collections::VecDeque<(u32, usize, Option<[usize; 4]>)>,
    frozen: Option<Frozen>,
    picture: Option<Arc<Picture>>,
    armed: Option<(u32, Option<Arc<Picture>>)>,
}

struct Frozen {
    inside: Vec<u16>,
    regions: Vec<Rect>,
    moved: Vec<Option<u32>>,
    peak: usize,
    pending: Option<Outside>,
}

impl Default for Tracker {
    fn default() -> Tracker {
        Tracker::new()
    }
}

impl Tracker {
    pub fn new() -> Tracker {
        Tracker {
            origin: Instant::now(),
            state: Mutex::new(State::default()),
        }
    }

    /// The tracker's own clock, from when it was made.
    pub fn now(&self) -> Duration {
        self.origin.elapsed()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn observe(&self, changed: &Cells) {
        self.observe_at(changed, self.now());
    }

    pub fn observe_at(&self, changed: &Cells, at: Duration) {
        self.lock().observe(changed, ms(at));
    }

    /// Freezes the regions that are moving by themselves now; frames from here are read without them. Returns the
    /// regions, empty when nothing moves by itself.
    pub fn arm(&self) -> Vec<Rect> {
        self.arm_at(self.now())
    }

    pub fn arm_at(&self, at: Duration) -> Vec<Rect> {
        let mut st = self.lock();
        st.armed = Some((ms(at), st.picture.clone()));
        st.frozen = st.freeze(ms(at));
        st.frozen
            .as_ref()
            .map(|f| f.regions.clone())
            .unwrap_or_default()
    }

    /// Reads the frames whole within `radius` points of a touch: a control under the finger may change nothing the
    /// tree shows, and a change drawn there must not be taken for the video it is drawn over.
    pub fn yield_around(&self, at: Point, radius: f32) {
        let mut st = self.lock();
        let s = st.sample_pt;
        let cols = st.cols;
        if let Some(f) = st.frozen.as_mut() {
            for (i, owner) in f.inside.iter_mut().enumerate() {
                let (x, y) = (
                    (i % cols) as f32 * s + s / 2.0,
                    (i / cols) as f32 * s + s / 2.0,
                );
                if (x - at.x).hypot(y - at.y) <= radius {
                    *owner = u16::MAX;
                }
            }
        }
    }

    /// The picture of the newest frame. The frame store shows it before it observes the frame's changed samples.
    pub fn show(&self, picture: Arc<Picture>) {
        let mut st = self.lock();
        if st.cols != picture.cols || st.rows != picture.rows {
            st.armed = None;
        }
        st.picture = Some(picture);
    }

    /// The picture of the newest frame.
    pub fn picture(&self) -> Option<Arc<Picture>> {
        self.lock().picture.clone()
    }

    /// What the frames drew in and around `region` since the last `arm`. `None` without a picture from before and
    /// after, when the screen changed size, or when `region` overlaps what was moving by itself.
    pub fn drawn(&self, region: Rect) -> Option<Drawn> {
        self.drawn_at(region, self.now())
    }

    pub fn drawn_at(&self, region: Rect, at: Duration) -> Option<Drawn> {
        let st = self.lock();
        let (since, Some(base)) = st.armed.clone()? else {
            return None;
        };
        let now = st.picture.as_ref()?;
        let n = st.cols * st.rows;
        if base.luma.len() != n || now.luma.len() != n || st.last.len() != n {
            return None;
        }
        let mine = Span::of(st.cols, st.rows, st.sample_pt, region);
        let ambient = |i: usize| {
            st.frozen
                .as_ref()
                .is_some_and(|f| f.inside.get(i).is_some_and(|&r| r != u16::MAX))
        };
        let changed_since = |i: usize| st.last[i] != NEVER && st.last[i] >= since;
        let (mut inside_now, mut inside_ever, mut outside_ever, mut last) = (0, 0, 0, None);
        for i in 0..n {
            if mine.has(i) {
                if ambient(i) {
                    return None;
                }
                if base.luma[i].abs_diff(now.luma[i]) > CHANGED_LEVELS {
                    inside_now += 1;
                }
                if changed_since(i) {
                    inside_ever += 1;
                    last = last.max(Some(st.last[i]));
                }
            } else if changed_since(i) && !ambient(i) {
                outside_ever += 1;
            }
        }
        let sample = st.sample_pt * st.sample_pt;
        let at = ms(at);
        Some(Drawn {
            inside_now: inside_now as f32 * sample,
            inside_ever: inside_ever as f32 * sample,
            outside_ever: outside_ever as f32 * sample,
            inside_quiet: Duration::from_millis(
                last.map_or(at.saturating_sub(since), |l| at.saturating_sub(l)) as u64,
            ),
        })
    }

    /// Stops leaving the regions out: a window changed, the screen turned, or the call ended.
    pub fn release(&self) {
        self.lock().frozen = None;
    }

    /// The change outside the regions since the last call, or `None` when nothing is frozen.
    pub fn take_outside(&self) -> Option<Outside> {
        let frozen = self.lock().frozen.as_mut()?.pending.take();
        Some(frozen.unwrap_or(Outside {
            area: 0.0,
            bounds: None,
        }))
    }

    /// The frozen regions that moved within the last `MOVING_GAP`.
    pub fn animating(&self) -> Vec<Rect> {
        self.animating_at(self.now())
    }

    pub fn animating_at(&self, at: Duration) -> Vec<Rect> {
        let at = ms(at);
        let st = self.lock();
        let Some(f) = &st.frozen else {
            return Vec::new();
        };
        f.regions
            .iter()
            .zip(&f.moved)
            .filter(|(_, m)| m.is_some_and(|m| at.saturating_sub(m) <= ms(MOVING_GAP)))
            .map(|(r, _)| *r)
            .collect()
    }
}

impl State {
    fn observe(&mut self, changed: &Cells, at: u32) {
        let n = changed.cols * changed.rows;
        if self.cols != changed.cols || self.rows != changed.rows || self.last.len() != n {
            *self = State {
                cols: changed.cols,
                rows: changed.rows,
                sample_pt: changed.sample_pt,
                last: vec![NEVER; n],
                prev: vec![NEVER; n],
                run: vec![NEVER; n],
                picture: self.picture.take(),
                ..State::default()
            };
        }
        let mut count = 0;
        let mut boxed: Option<[usize; 4]> = None;
        for i in changed.ones() {
            count += 1;
            let (c, r) = (i % self.cols, i / self.cols);
            boxed = Some(match boxed {
                None => [c, r, c, r],
                Some([c0, r0, c1, r1]) => [c0.min(c), r0.min(r), c1.max(c), r1.max(r)],
            });
            let last = self.last[i];
            if last == NEVER {
                self.run[i] = at;
            } else if at.saturating_sub(last) > RUN_GAP {
                self.prev[i] = last;
                self.run[i] = at;
            }
            self.last[i] = at;
        }
        self.frames.push_back((at, count, boxed));
        while self
            .frames
            .front()
            .is_some_and(|(t, _, _)| at.saturating_sub(*t) > RECUR)
        {
            self.frames.pop_front();
        }
        if let Some(f) = &mut self.frozen {
            f.take(changed, at, self.sample_pt);
        }
    }

    fn steady(&self, i: usize, now: u32) -> bool {
        let last = self.last[i];
        last != NEVER
            && now.saturating_sub(last) <= RUN_GAP
            && last.saturating_sub(self.run[i]) >= HELD
    }

    fn recurring(&self, i: usize, now: u32) -> bool {
        let (last, prev) = (self.last[i], self.prev[i]);
        last != NEVER
            && prev != NEVER
            && now.saturating_sub(last) <= REST
            && now.saturating_sub(prev) <= RECUR
    }

    fn clusters(&self, member: &[bool]) -> Vec<Vec<usize>> {
        let (cols, rows) = (self.cols, self.rows);
        let mut seen = vec![false; member.len()];
        let mut groups = Vec::new();
        for start in 0..member.len() {
            if !member[start] || seen[start] {
                continue;
            }
            seen[start] = true;
            let mut members = vec![start];
            let mut at = 0;
            while at < members.len() {
                let (r, c) = (members[at] / cols, members[at] % cols);
                at += 1;
                for nr in r.saturating_sub(JOIN)..(r + JOIN + 1).min(rows) {
                    for nc in c.saturating_sub(JOIN)..(c + JOIN + 1).min(cols) {
                        let j = nr * cols + nc;
                        if member[j] && !seen[j] {
                            seen[j] = true;
                            members.push(j);
                        }
                    }
                }
            }
            groups.push(members);
        }
        groups
    }

    /// Samples that changed over and over make a region when it is big enough and moving now. A sweep leaves each
    /// sample still between passes, so a region of those must show passes one after another across at least
    /// `HELD`: two page transitions a second apart look the same sample by sample and not as a region.
    fn region_of_sweeps(&self, members: &[usize], now: u32) -> bool {
        let mut lasts: Vec<u32> = members.iter().map(|&i| self.last[i]).collect();
        lasts.sort_unstable();
        let [c0, r0, c1, r1] = self.bounds(members);
        let rests: Vec<u32> = self
            .frames
            .iter()
            .filter(|(_, _, b)| {
                b.is_none_or(|[bc0, br0, bc1, br1]| bc1 < c0 || bc0 > c1 || br1 < r0 || br0 > r1)
            })
            .map(|(t, _, _)| *t)
            .collect();
        lasts.last().is_some_and(|l| !paused(&rests, *l, now))
            && lasts[lasts.len() - 1] - lasts[0] >= HELD
            && lasts.windows(2).all(|w| !paused(&rests, w[0], w[1]))
    }

    fn bounds(&self, members: &[usize]) -> [usize; 4] {
        let cols = self.cols;
        let (mut c0, mut r0, mut c1, mut r1) = (usize::MAX, usize::MAX, 0, 0);
        for &i in members {
            (c0, r0) = (c0.min(i % cols), r0.min(i / cols));
            (c1, r1) = (c1.max(i % cols), r1.max(i / cols));
        }
        [c0, r0, c1, r1]
    }

    fn fills_screen(&self, members: &[usize]) -> bool {
        let [c0, r0, c1, r1] = self.bounds(members);
        let w = (c1 + GROW + 1).min(self.cols) - c0.saturating_sub(GROW);
        let h = (r1 + GROW + 1).min(self.rows) - r0.saturating_sub(GROW);
        (w * h) as f32 >= SCREEN_SHARE * (self.cols * self.rows) as f32
    }

    fn freeze(&self, now: u32) -> Option<Frozen> {
        if self.last.is_empty() {
            return None;
        }
        let since = now.saturating_sub(BASELINE);
        let recent: Vec<&(u32, usize, Option<[usize; 4]>)> =
            self.frames.iter().filter(|(t, _, _)| *t >= since).collect();
        if recent.len() < MIN_FRAMES {
            return None;
        }
        let mut gaps: Vec<u32> = recent.windows(2).map(|w| w[1].0 - w[0].0).collect();
        gaps.sort_unstable();
        if gaps[gaps.len() / 2] > SPARSE_GAP {
            return None;
        }
        let (cols, rows) = (self.cols, self.rows);
        let cells = cols * rows;
        let s = self.sample_pt;
        let big = |m: &Vec<usize>| m.len() as f32 * s * s >= MIN_REGION_AREA;
        let steady: Vec<bool> = (0..cells).map(|i| self.steady(i, now)).collect();
        let sweeping: Vec<bool> = (0..cells)
            .map(|i| !steady[i] && self.recurring(i, now))
            .collect();
        let mut kept: Vec<Vec<usize>> = self
            .clusters(&steady)
            .into_iter()
            .filter(|m| big(m))
            .chain(
                self.clusters(&sweeping)
                    .into_iter()
                    .filter(|m| big(m) && self.region_of_sweeps(m, now)),
            )
            .filter(|m| !self.fills_screen(m))
            .collect();
        if kept.is_empty() {
            return None;
        }
        kept.sort_by_key(|m| std::cmp::Reverse(m.len()));
        kept.truncate(MAX_REGIONS);
        let mut inside = vec![u16::MAX; cells];
        let mut regions = Vec::new();
        for members in &kept {
            let id = regions.len() as u16;
            let (mut c0, mut c1, mut r0, mut r1) = (cols, 0, rows, 0);
            for &i in members {
                let (r, c) = (i / cols, i % cols);
                for nr in r.saturating_sub(GROW)..(r + GROW + 1).min(rows) {
                    for nc in c.saturating_sub(GROW)..(c + GROW + 1).min(cols) {
                        let j = nr * cols + nc;
                        if inside[j] == u16::MAX {
                            inside[j] = id;
                            c0 = c0.min(nc);
                            c1 = c1.max(nc + 1);
                            r0 = r0.min(nr);
                            r1 = r1.max(nr + 1);
                        }
                    }
                }
            }
            if c0 >= c1 {
                continue;
            }
            regions.push(Rect {
                x: c0 as f32 * s,
                y: r0 as f32 * s,
                w: (c1 - c0) as f32 * s,
                h: (r1 - r0) as f32 * s,
            });
        }
        let peak = recent.iter().map(|(_, n, _)| *n).max().unwrap_or(0);
        Some(Frozen {
            moved: vec![None; regions.len()],
            inside,
            regions,
            peak,
            pending: None,
        })
    }
}

/// Whether a region rested between two of its changes: a frame came more than `RUN_GAP` after the first and changed
/// nothing inside the region (`rests`, the times of those frames in order), or the two are further apart than
/// `BASELINE`. A gap with no such frame in it is the stream's, not the sweep's: the API 37 emulator showed a shimmer at
/// about 8 frames a second, with single gaps of 300 to 900 ms between the frames that touched it (D197).
fn paused(rests: &[u32], from: u32, to: u32) -> bool {
    let after = rests.partition_point(|&t| t <= from + RUN_GAP);
    to - from > BASELINE || (to - from > RUN_GAP && rests.get(after).is_some_and(|&t| t < to))
}

impl Frozen {
    fn take(&mut self, changed: &Cells, at: u32, sample_pt: f32) {
        if self.inside.len() != changed.cols * changed.rows {
            return;
        }
        let cols = changed.cols;
        let mut inside_n = 0;
        let mut hit = [false; MAX_REGIONS];
        for i in changed.ones() {
            let region = self.inside[i];
            if region != u16::MAX {
                inside_n += 1;
                hit[region as usize] = true;
            }
        }
        let burst = inside_n >= BURST_MIN && inside_n > BURST * self.peak;
        let (mut count, mut c0, mut c1, mut r0, mut r1) = (0usize, usize::MAX, 0, usize::MAX, 0);
        for i in changed.ones() {
            if self.inside[i] == u16::MAX || burst {
                let (r, c) = (i / cols, i % cols);
                count += 1;
                c0 = c0.min(c);
                c1 = c1.max(c + 1);
                r0 = r0.min(r);
                r1 = r1.max(r + 1);
            }
        }
        for (k, h) in hit.into_iter().take(self.regions.len()).enumerate() {
            if h {
                self.moved[k] = Some(at);
            }
        }
        let area = count as f32 * sample_pt * sample_pt;
        let bounds = (count > 0).then(|| Rect {
            x: c0 as f32 * sample_pt,
            y: r0 as f32 * sample_pt,
            w: (c1 - c0) as f32 * sample_pt,
            h: (r1 - r0) as f32 * sample_pt,
        });
        self.pending = Some(match (self.pending, bounds) {
            (Some(p), Some(b)) => Outside {
                area: p.area.max(area),
                bounds: Some(p.bounds.map_or(b, |pb| pb.union(b))),
            },
            (Some(p), None) => p,
            (None, _) => Outside { area, bounds },
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settle::{Config, Detector, Input, State as Settle};

    const COLS: usize = 100;
    const ROWS: usize = 200;
    const FRAME: u64 = 33;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    fn cells(rs: &[Rect]) -> Cells {
        let mut c = Cells::new(COLS, ROWS, 4.0);
        for r in rs {
            c.fill(*r);
        }
        c
    }

    proptest::proptest! {
        #[test]
        fn a_region_counts_the_samples_it_covers_as_cells_of_the_rect_do(
            before in proptest::collection::vec(proptest::prelude::any::<u8>(), 12 * 9),
            after in proptest::collection::vec(proptest::prelude::any::<u8>(), 12 * 9),
            x in -20f32..60.0, y in -20f32..45.0, w in 0f32..70.0, h in 0f32..50.0,
        ) {
            let picture = |luma: Vec<u8>| Picture { cols: 12, rows: 9, sample_pt: 4.0, luma };
            let (a, b) = (picture(before), picture(after));
            let region = rect(x, y, w, h);
            let mine = Cells::of_rect(12, 9, 4.0, region);
            let naive = (0..12 * 9)
                .filter(|&i| mine.has(i) && a.luma[i].abs_diff(b.luma[i]) > CHANGED_LEVELS)
                .count() as f32
                * 16.0;
            proptest::prop_assert_eq!(b.differs_from(&a, region), Some(naive));
            let span = Span::of(12, 9, 4.0, region);
            proptest::prop_assert!((0..12 * 9).all(|i| span.has(i) == mine.has(i)));
        }
    }

    #[test]
    fn a_picture_differs_from_another_only_in_the_region_asked() {
        let flat = |luma: Vec<u8>| Picture {
            cols: 4,
            rows: 4,
            sample_pt: 4.0,
            luma,
        };
        let before = flat(vec![0; 16]);
        let mut moved = vec![0; 16];
        moved[0] = 200;
        moved[15] = 200;
        moved[14] = CHANGED_LEVELS;
        let after = flat(moved);
        assert_eq!(
            after.differs_from(&before, rect(0.0, 0.0, 16.0, 16.0)),
            Some(32.0)
        );
        assert_eq!(
            after.differs_from(&before, rect(0.0, 8.0, 16.0, 8.0)),
            Some(16.0)
        );
        let other = Picture {
            cols: 2,
            rows: 8,
            ..before.clone()
        };
        assert_eq!(after.differs_from(&other, rect(0.0, 0.0, 16.0, 16.0)), None);
    }

    fn video() -> Rect {
        rect(0.0, 200.0, 400.0, 240.0)
    }

    fn done(s: Settle) -> Option<(bool, bool, Duration)> {
        match s {
            Settle::Done {
                settled,
                changed,
                elapsed,
                ..
            } => Some((settled, changed, elapsed)),
            Settle::Waiting => None,
        }
    }

    /// What the actor does with a frame while an action is being settled: the change outside the regions when they
    /// are frozen, the whole change otherwise.
    fn input(t: &Tracker, whole: &Cells) -> Input {
        match t.take_outside() {
            Some(o) => Input::Frame {
                changed_area_pt2: o.area,
                changed_box: o.bounds.unwrap_or(rect(0.0, 0.0, 0.0, 0.0)),
            },
            None => {
                let area = whole.count() as f32 * 16.0;
                Input::Frame {
                    changed_area_pt2: area,
                    changed_box: rect(0.0, 0.0, 400.0, area / 400.0),
                }
            }
        }
    }

    /// A screen that moved in `moving` every frame for `warm_ms`, an action at `warm_ms` and, from `tap_at`, the
    /// extra change `effect` for `effect_frames` frames. Returns when the detector finished.
    fn run(
        moving: &[Rect],
        warm_ms: u64,
        tap_at: u64,
        effect: &[Rect],
        effect_frames: u64,
        masked: bool,
    ) -> Option<(bool, bool, Duration)> {
        let t = Tracker::new();
        let mut at = 0;
        while at < warm_ms {
            t.observe_at(&cells(moving), ms(at));
            at += FRAME;
        }
        let start = ms(warm_ms);
        if masked {
            t.arm_at(start);
        }
        let mut det = Detector::new(Config::action(), start);
        let mut frames_of_effect = 0;
        let mut at = warm_ms;
        while at <= warm_ms + 6_000 {
            let mut now = cells(moving);
            if at >= tap_at && frames_of_effect < effect_frames {
                for r in effect {
                    now.fill(*r);
                }
                frames_of_effect += 1;
            }
            t.observe_at(&now, ms(at));
            let i = if masked {
                input(&t, &now)
            } else {
                let area = now.count() as f32 * 16.0;
                Input::Frame {
                    changed_area_pt2: area,
                    changed_box: rect(0.0, 0.0, 400.0, area / 400.0),
                }
            };
            det.feed(i, ms(at));
            if let Some(d) = done(det.poll(ms(at))) {
                return Some(d);
            }
            at += FRAME;
        }
        None
    }

    #[test]
    fn a_tap_beside_a_playing_video_settles_in_about_the_quiet_time() {
        let button = rect(100.0, 600.0, 200.0, 30.0);
        let (settled, changed, elapsed) =
            run(&[video()], 800, 900, &[button], 3, true).expect("done");
        assert!(settled && changed, "settled {settled} changed {changed}");
        assert!(
            (350..=500).contains(&(elapsed.as_millis() as u64)),
            "{elapsed:?}"
        );
    }

    #[test]
    fn the_same_tap_without_the_mask_runs_to_the_timeout() {
        let button = rect(100.0, 600.0, 200.0, 30.0);
        let (settled, _, elapsed) = run(&[video()], 800, 900, &[button], 3, false).expect("done");
        assert!(!settled);
        assert!(elapsed >= ms(5_000));
    }

    #[test]
    fn a_tap_that_changes_nothing_beside_a_video_says_so_after_the_first_change_window() {
        let (settled, changed, elapsed) =
            run(&[video()], 800, u64::MAX, &[], 0, true).expect("done");
        assert!(settled && !changed);
        assert!(
            (500..=540).contains(&(elapsed.as_millis() as u64)),
            "{elapsed:?}"
        );
    }

    #[test]
    fn a_tap_on_a_control_drawn_over_the_video_is_seen() {
        let button = rect(120.0, 300.0, 120.0, 60.0);
        let video_around_it: Vec<Rect> = vec![
            rect(0.0, 200.0, 400.0, 100.0),
            rect(0.0, 360.0, 400.0, 80.0),
            rect(0.0, 300.0, 120.0, 60.0),
            rect(240.0, 300.0, 160.0, 60.0),
        ];
        let (settled, changed, elapsed) =
            run(&video_around_it, 800, 900, &[button], 3, true).expect("done");
        assert!(settled && changed, "settled {settled} changed {changed}");
        assert!(elapsed < ms(1_000), "{elapsed:?}");
    }

    #[test]
    fn a_shimmer_that_resolves_to_content_is_seen() {
        let band = |n: u64| rect(((n * 12) % 400) as f32, 200.0, 80.0, 240.0);
        let t = Tracker::new();
        let (mut at, mut n) = (0, 0);
        while at < 2_500 {
            t.observe_at(&cells(&[band(n)]), ms(at));
            at += FRAME;
            n += 1;
        }
        assert!(!t.arm_at(ms(at)).is_empty());
        let mut det = Detector::new(Config::action(), ms(at));
        let mut seen = None;
        let mut resolved = false;
        let end = at + 6_000;
        while at < end {
            let now = if at < 2_900 {
                cells(&[band(n)])
            } else if !resolved {
                resolved = true;
                cells(&[video()])
            } else {
                cells(&[])
            };
            t.observe_at(&now, ms(at));
            det.feed(input(&t, &now), ms(at));
            if let Some(d) = done(det.poll(ms(at))) {
                seen = Some(d);
                break;
            }
            at += FRAME;
            n += 1;
        }
        let (settled, changed, elapsed) = seen.expect("done");
        assert!(settled && changed, "settled {settled} changed {changed}");
        assert!(elapsed < ms(1_500), "{elapsed:?}");
    }

    /// The API 37 emulator's stream showed a shimmer at about 8 frames a second with single gaps of 300 to 900 ms
    /// between the frames that touched it (D197); the sweep must still read as one.
    #[test]
    fn a_shimmer_seen_through_a_stream_with_gaps_is_ambient() {
        let band = |at: u64| {
            rect(
                (((at * 2 / 5) % 480) as f32 - 80.0).max(0.0),
                200.0,
                80.0,
                240.0,
            )
        };
        let gaps = [90, 100, 110, 420, 95, 105, 680, 100, 85, 900, 110, 95];
        let t = Tracker::new();
        let (mut at, mut k) = (0, 0);
        while at < 4_000 {
            t.observe_at(&cells(&[band(at)]), ms(at));
            at += gaps[k % gaps.len()];
            k += 1;
        }
        let last = at - gaps[(k - 1) % gaps.len()];
        assert!(!t.arm_at(ms(last + 60)).is_empty());
    }

    #[test]
    fn two_page_changes_a_second_apart_beside_a_video_are_not_ambient() {
        let t = Tracker::new();
        let page = rect(0.0, 0.0, 400.0, 200.0);
        let mut at = 0;
        while at < 3_000 {
            let mut now = cells(&[video()]);
            if (1_000..1_300).contains(&at) || (2_300..2_600).contains(&at) {
                now.fill(page);
            }
            t.observe_at(&now, ms(at));
            at += FRAME;
        }
        let regions = t.arm_at(ms(at));
        assert_eq!(regions.len(), 1, "{regions:?}");
        assert!(regions[0].y >= 190.0, "{regions:?}");
    }

    #[test]
    fn a_touch_inside_a_region_is_read_whole_around_the_finger_only() {
        let t = Tracker::new();
        for at in (0..=800).step_by(FRAME as usize) {
            t.observe_at(&cells(&[video()]), ms(at));
        }
        assert_eq!(t.arm_at(ms(825)).len(), 1);
        t.yield_around(Point { x: 200.0, y: 320.0 }, 40.0);
        t.observe_at(&cells(&[rect(180.0, 300.0, 40.0, 40.0)]), ms(833));
        let near = t.take_outside().expect("frozen");
        assert!(near.area >= 1000.0, "{near:?}");
        t.observe_at(&cells(&[rect(10.0, 400.0, 40.0, 40.0)]), ms(866));
        assert_eq!(t.take_outside().map(|o| o.area), Some(0.0));
    }

    #[test]
    fn a_window_change_lets_frames_in_whole_again() {
        let t = Tracker::new();
        let mut at = 0;
        while at < 800 {
            t.observe_at(&cells(&[video()]), ms(at));
            at += FRAME;
        }
        assert!(!t.arm_at(ms(800)).is_empty());
        t.observe_at(&cells(&[video()]), ms(833));
        assert_eq!(t.take_outside().map(|o| o.area), Some(0.0));
        t.release();
        t.observe_at(&cells(&[video()]), ms(866));
        assert_eq!(t.take_outside(), None);
    }

    #[test]
    fn a_screen_with_nothing_moving_by_itself_is_read_as_before() {
        let t = Tracker::new();
        for (i, at) in (0..800).step_by(FRAME as usize).enumerate() {
            let r = rect((i % 4) as f32 * 100.0, 100.0, 60.0, 60.0);
            t.observe_at(&cells(&[r]), ms(at));
        }
        assert!(t.arm_at(ms(800)).is_empty());
        t.observe_at(&cells(&[video()]), ms(833));
        assert_eq!(t.take_outside(), None);
    }

    #[test]
    fn a_region_that_just_started_moving_is_not_ambient() {
        let t = Tracker::new();
        for at in (0..=300).step_by(FRAME as usize) {
            t.observe_at(&cells(&[video()]), ms(at));
        }
        assert!(t.arm_at(ms(300)).is_empty());
    }

    #[test]
    fn a_region_that_stopped_is_not_ambient() {
        let t = Tracker::new();
        for at in (0..=600).step_by(FRAME as usize) {
            t.observe_at(&cells(&[video()]), ms(at));
        }
        assert!(t.arm_at(ms(900)).is_empty());
    }

    #[test]
    fn a_stalled_stream_is_not_taken_for_steady_motion() {
        let t = Tracker::new();
        for at in (0..=600).step_by(FRAME as usize) {
            t.observe_at(&cells(&[video()]), ms(at));
        }
        assert!(t.arm_at(ms(1_500)).is_empty());
    }

    #[test]
    fn a_stream_that_shows_a_screen_every_500_ms_shows_no_pattern() {
        let t = Tracker::new();
        for at in (0..=3_000).step_by(500) {
            t.observe_at(&cells(&[video()]), ms(at));
        }
        assert!(t.arm_at(ms(3_000)).is_empty());
    }

    #[test]
    fn a_small_moving_area_is_left_to_the_thresholds() {
        let t = Tracker::new();
        for at in (0..=600).step_by(FRAME as usize) {
            t.observe_at(&cells(&[rect(100.0, 100.0, 48.0, 48.0)]), ms(at));
        }
        assert!(t.arm_at(ms(600)).is_empty());
    }

    /// A page change, then the encoder's repeated frames (one each 100 ms on Android) redrawing scattered samples
    /// across the whole still screen as it sharpens the picture, then a caret blink.
    #[test]
    fn an_encoder_sharpening_a_still_screen_is_not_a_region_that_animates() {
        let t = Tracker::new();
        let screen = rect(0.0, 0.0, COLS as f32 * 4.0, ROWS as f32 * 4.0);
        let mut at = 0;
        while at < 1_000 {
            t.observe_at(&Cells::new(COLS, ROWS, 4.0), ms(at));
            at += 100;
        }
        t.observe_at(&cells(&[screen]), ms(1_000));
        let mut seed: u64 = 7;
        for at in (1_100..=2_000).step_by(100) {
            let mut c = Cells::new(COLS, ROWS, 4.0);
            for i in 0..COLS * ROWS {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                if (seed >> 33).is_multiple_of(20) {
                    c.set(i % COLS, i / COLS);
                }
            }
            t.observe_at(&c, ms(at));
        }
        let regions = t.arm_at(ms(2_050));
        assert!(
            regions
                .iter()
                .all(|r| r.w * r.h < 0.9 * screen.w * screen.h),
            "{regions:?}"
        );
        t.observe_at(&cells(&[rect(200.0, 300.0, 4.0, 20.0)]), ms(2_100));
        assert!(t.animating_at(ms(2_150)).is_empty());
    }

    #[test]
    fn motion_over_the_whole_screen_leaves_nothing_beside_it_and_is_not_a_region() {
        let t = Tracker::new();
        let screen = rect(0.0, 0.0, COLS as f32 * 4.0, ROWS as f32 * 4.0);
        for at in (0..=600).step_by(FRAME as usize) {
            t.observe_at(&cells(&[screen]), ms(at));
        }
        assert!(t.arm_at(ms(600)).is_empty());
        t.observe_at(&cells(&[screen]), ms(633));
        assert!(t.animating_at(ms(650)).is_empty());
    }

    #[test]
    fn the_regions_that_move_are_named_while_they_move() {
        let t = Tracker::new();
        for at in (0..=600).step_by(FRAME as usize) {
            t.observe_at(&cells(&[video()]), ms(at));
        }
        let regions = t.arm_at(ms(600));
        assert_eq!(regions.len(), 1);
        let r = regions[0];
        assert!(r.contains(video()) && r.w <= 408.0 && r.h <= 248.0, "{r:?}");
        t.observe_at(&cells(&[video()]), ms(633));
        assert_eq!(t.animating_at(ms(700)), regions);
        assert!(t.animating_at(ms(900)).is_empty());
    }
}
