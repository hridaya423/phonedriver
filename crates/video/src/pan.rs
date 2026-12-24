//! One picture of a drawn page larger than the screen, a map or a plan, out of the pictures taken while it is moved
//! under the finger (decision D1411).

use crate::marks::{Canvas, decode, encode};

/// An edge is a step of brightness of at least this much between neighbours.
const EDGE: i32 = 20;
/// Two pixels of the same drawing differ by less than this after a move.
const ALIKE: i32 = 18;
const POINTS: usize = 900;
const FEW: usize = 40;
/// The share of the edges that must agree on a move.
const AGREE: f32 = 0.62;
/// The same where the page is not where the finger should have left it.
const SURE: f32 = 0.8;
/// The same where the screen stands at a seam, and the pictures on both sides are some pixels apart.
const SEAM: f32 = 0.35;
/// How far beside the way it was dragged the page is looked for, in pixels.
const ASIDE: i32 = 24;
const NEAR: i32 = 6;
/// The longest side of a picture sent, so that it is not shrunk on its way to a model.
const PART: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

pub struct Shot {
    canvas: Canvas,
    soft: Vec<[u8; 3]>,
}

impl Area {
    pub fn within(self, other: Area) -> Area {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        Area {
            x,
            y,
            w: (self.x + self.w).min(other.x + other.w).saturating_sub(x),
            h: (self.y + self.h).min(other.y + other.h).saturating_sub(y),
        }
    }

    pub fn with(self, other: Area) -> Area {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Area {
            x,
            y,
            w: (self.x + self.w).max(other.x + other.w) - x,
            h: (self.y + self.h).max(other.y + other.h) - y,
        }
    }
}

impl Shot {
    pub fn of(png: &[u8]) -> Result<Shot, String> {
        let canvas = decode(png)?;
        let soft = softened(&canvas.rgb, canvas.w, canvas.h);
        Ok(Shot { canvas, soft })
    }

    fn at(&self, x: usize, y: usize) -> [u8; 3] {
        self.soft[y * self.canvas.w + x]
    }

    /// Points on the edges of the drawing in `area`, spread over it.
    fn edges(&self, area: Area, most: usize) -> Vec<(i32, i32, [u8; 3])> {
        let mut found = Vec::new();
        for y in area.y..(area.y + area.h).saturating_sub(1) {
            for x in area.x..(area.x + area.w).saturating_sub(1) {
                let v = self.at(x, y);
                if apart(v, self.at(x + 1, y)) + apart(v, self.at(x, y + 1)) > EDGE {
                    found.push(((x - area.x) as i32, (y - area.y) as i32, v));
                }
            }
        }
        let step = found.len().div_ceil(most).max(1);
        // A step that shares no factor with a row's length keeps the points from standing in columns.
        found.into_iter().step_by(step | 1).collect()
    }
}

/// How far two colours are apart, in the channel where they differ most: a map's land and road can be equally bright.
fn apart(a: [u8; 3], b: [u8; 3]) -> i32 {
    let by = |i: usize| i32::from(a[i].abs_diff(b[i]));
    by(0).max(by(1)).max(by(2))
}

/// Each pixel the mean of the nine around it, so that a search in steps of two still meets a thin line.
pub(crate) fn softened(rgb: &[u8], w: usize, h: usize) -> Vec<[u8; 3]> {
    let (pixels, _) = rgb.as_chunks::<3>();
    let mut out = vec![[0; 3]; w * h];
    for y in 0..h {
        for x in 0..w {
            let (mut sum, mut n) = ([0u32; 3], 0);
            for yy in y.saturating_sub(1)..(y + 2).min(h) {
                for xx in x.saturating_sub(1)..(x + 2).min(w) {
                    for (sum, v) in sum.iter_mut().zip(pixels[yy * w + xx]) {
                        *sum += u32::from(v);
                    }
                    n += 1;
                }
            }
            out[y * w + x] = sum.map(|v| (v / n) as u8);
        }
    }
    out
}

/// The part of the screen that moved between two pictures: the drawing without the bars around it.
pub fn moving(a: &Shot, b: &Shot) -> Option<Area> {
    let (w, h) = (a.canvas.w, a.canvas.h);
    if (w, h) != (b.canvas.w, b.canvas.h) {
        return None;
    }
    let (mut rows, mut columns) = (vec![0usize; h], vec![0usize; w]);
    for (y, row) in rows.iter_mut().enumerate() {
        for (x, column) in columns.iter_mut().enumerate() {
            if apart(a.at(x, y), b.at(x, y)) > ALIKE {
                *row += 1;
                *column += 1;
            }
        }
    }
    let span = |counts: &[usize], across: usize| {
        let enough = (across / 50).max(3);
        let first = counts.iter().position(|n| *n >= enough)?;
        let last = counts.iter().rposition(|n| *n >= enough)?;
        Some((first, last + 1 - first))
    };
    let ((y, h), (x, w)) = (span(&rows, w)?, span(&columns, h)?);
    // The edge of what moved takes in a line of the bar beside it.
    (w > 8 && h > 8).then(|| Area {
        x: x + 2,
        y: y + 2,
        w: w - 4,
        h: h - 4,
    })
}

/// The edges of `a` that are not in the same place in `b`: what is alike in both says nothing of a move, as a title
/// pinned over a map or a road along the way.
fn changed(a: &Shot, b: &Shot, area: Area) -> Vec<(i32, i32, [u8; 3])> {
    let mut points = a.edges(area, usize::MAX);
    points.retain(|&(x, y, v)| apart(b.at(area.x + x as usize, area.y + y as usize), v) >= ALIKE);
    points
}

/// Whether `now` holds next to nothing but what stood there before the move: the drawing has ended.
pub fn ended(last: &Shot, now: &Shot, area: Area) -> bool {
    changed(now, last, area).len() < FEW
}

/// How far the drawing in `area` moved from `a` to `b`, looked for along `meant`. `None` when there is too little
/// drawn to tell, or it did not move as one.
pub fn moved(a: &Shot, b: &Shot, area: Area, meant: (i32, i32)) -> Option<(i32, i32)> {
    let points = changed(a, b, area);
    let back = changed(b, a, area);
    if back.len() > points.len() * 2 {
        return shifted(back, a, area, (-meant.0, -meant.1)).map(|(x, y)| (-x, -y));
    }
    shifted(points, b, area, meant)
}

fn shifted(
    points: Vec<(i32, i32, [u8; 3])>,
    b: &Shot,
    area: Area,
    meant: (i32, i32),
) -> Option<(i32, i32)> {
    if points.len() < FEW {
        return None;
    }
    let step = points.len().div_ceil(POINTS) | 1;
    let points: Vec<_> = points.into_iter().step_by(step).collect();
    let (w, h) = (area.w as i32, area.h as i32);
    let score = |dx: i32, dy: i32| -> f32 {
        let (mut same, mut inside) = (0, 0);
        for &(x, y, v) in &points {
            let (x, y) = (x + dx, y + dy);
            if x < 0 || y < 0 || x >= w || y >= h {
                continue;
            }
            inside += 1;
            let there = b.at(area.x + x as usize, area.y + y as usize);
            same += usize::from(apart(there, v) < ALIKE);
        }
        match inside < FEW.max(points.len() / 8) {
            true => 0.0,
            false => same as f32 / inside as f32,
        }
    };
    let span = |by: i32| {
        let far = by + by / 2;
        (far.min(0) - ASIDE)..=(far.max(0) + ASIDE)
    };
    // Where it should be by the finger's way comes first: rows of houses look alike a house further on.
    let near = |by: i32| by - NEAR..=by + NEAR;
    best(near(meant.0), near(meant.1), AGREE, score)
        .or_else(|| best(span(meant.0), span(meant.1), SURE, score))
}

fn best(
    xs: std::ops::RangeInclusive<i32>,
    ys: std::ops::RangeInclusive<i32>,
    agree: f32,
    score: impl Fn(i32, i32) -> f32,
) -> Option<(i32, i32)> {
    let mut top = (0.0, 0, 0);
    for dy in ys.step_by(2) {
        for dx in xs.clone().step_by(2) {
            let s = score(dx, dy);
            if s > top.0 {
                top = (s, dx, dy);
            }
        }
    }
    let (_, x, y) = top;
    for dy in y - 2..=y + 2 {
        for dx in x - 2..=x + 2 {
            let s = score(dx, dy);
            if s > top.0 {
                top = (s, dx, dy);
            }
        }
    }
    (top.0 >= agree).then_some((top.1, top.2))
}

/// The pictures laid beside each other.
pub struct Whole {
    pub area: Area,
    /// Where on the whole the screen was last known to stand.
    pub now: (i32, i32),
    w: usize,
    h: usize,
    rgb: Vec<u8>,
    soft: Vec<[u8; 3]>,
    pinned: Vec<bool>,
    shown: Vec<bool>,
}

/// What stays in its place on the screen while the drawing moves under it, as a title or a button does: the edges that
/// most of the moves left where they were.
fn pinned(area: Area, shots: &[(Shot, (i32, i32))]) -> Vec<bool> {
    let mut stayed = vec![0usize; area.w * area.h];
    for pair in shots.windows(2) {
        for (x, y, v) in pair[0].0.edges(area, usize::MAX) {
            let (x, y) = (x as usize, y as usize);
            let there = pair[1].0.at(area.x + x, area.y + y);
            stayed[y * area.w + x] += usize::from(apart(there, v) < ALIKE);
        }
    }
    let mut held = vec![false; area.w * area.h];
    for (i, _) in stayed
        .iter()
        .enumerate()
        .filter(|(_, n)| **n >= 3 && **n * 10 > (shots.len() - 1) * 6)
    {
        let (x, y) = (i % area.w, i / area.w);
        for yy in y.saturating_sub(3)..(y + 4).min(area.h) {
            for xx in x.saturating_sub(3)..(x + 4).min(area.w) {
                held[yy * area.w + xx] = true;
            }
        }
    }
    held
}

impl Whole {
    /// `shots` with the place of each one's `area` on the page.
    pub fn of(area: Area, shots: &[(Shot, (i32, i32))]) -> Option<Whole> {
        let left = shots.iter().map(|(_, at)| at.0).min()?;
        let top = shots.iter().map(|(_, at)| at.1).min()?;
        let w = (shots.iter().map(|(_, at)| at.0).max()? - left) as usize + area.w;
        let h = (shots.iter().map(|(_, at)| at.1).max()? - top) as usize + area.h;
        let pinned = pinned(area, shots);
        let mut rgb = vec![128; w * h * 3];
        let mut shown = vec![false; w * h];
        for (shot, at) in shots {
            let (x, y) = ((at.0 - left) as usize, (at.1 - top) as usize);
            for (i, pinned) in pinned.iter().enumerate() {
                let (col, row) = (i % area.w, i / area.w);
                let to = (y + row) * w + x + col;
                if !pinned || !shown[to] {
                    let from = ((area.y + row) * shot.canvas.w + area.x + col) * 3;
                    rgb[to * 3..to * 3 + 3].copy_from_slice(&shot.canvas.rgb[from..from + 3]);
                    shown[to] = true;
                }
            }
        }
        let soft = softened(&rgb, w, h);
        let (_, now) = shots.last()?;
        Some(Whole {
            area,
            now: (now.0 - left, now.1 - top),
            w,
            h,
            rgb,
            soft,
            pinned,
            shown,
        })
    }

    fn cuts(&self) -> (usize, usize) {
        (self.w.div_ceil(PART), self.h.div_ceil(PART))
    }

    /// The whole as pictures, row by row, none larger than a model takes at its full size.
    pub fn parts(&self) -> Result<Vec<Vec<u8>>, String> {
        let (across, down) = self.cuts();
        let mut parts = Vec::new();
        for i in 0..across * down {
            let (x, y) = self.origin(i);
            let (w, h) = (
                (self.w / across).min(self.w - x),
                (self.h / down).min(self.h - y),
            );
            let mut rgb = Vec::with_capacity(w * h * 3);
            for row in y..y + h {
                rgb.extend_from_slice(
                    &self.rgb[(row * self.w + x) * 3..(row * self.w + x + w) * 3],
                );
            }
            parts.push(encode(w, h, &rgb)?);
        }
        Ok(parts)
    }

    /// The parts, counted from 1, of which some was in no picture and is grey.
    pub fn unseen(&self) -> Vec<usize> {
        let (across, down) = self.cuts();
        let (w, h) = (self.w / across, self.h / down);
        let grey = |part: usize| {
            let (x, y) = self.origin(part);
            let row = |row: usize| &self.shown[row * self.w + x..row * self.w + x + w];
            (y..y + h).flat_map(row).filter(|shown| !**shown).count()
        };
        (0..across * down)
            .filter(|part| grey(*part) * 100 > w * h)
            .map(|part| part + 1)
            .collect()
    }

    fn origin(&self, part: usize) -> (usize, usize) {
        let (across, down) = self.cuts();
        (
            part % across * (self.w / across),
            part / across * (self.h / down),
        )
    }

    /// The place on the whole of a point on one of its `parts`, counted from 1.
    pub fn place(&self, part: usize, x: f32, y: f32) -> Option<(i32, i32)> {
        let (across, down) = self.cuts();
        let part = part.checked_sub(1).filter(|p| *p < across * down)?;
        let (left, top) = self.origin(part);
        let (x, y) = (left as i32 + x as i32, top as i32 + y as i32);
        (x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h).then_some((x, y))
    }

    /// Where on the whole the screen stands now: by what is drawn on it, or where it was moved to when that is too
    /// little. `None` when it shows something else.
    pub fn stands(&self, shot: &Shot) -> Option<(i32, i32)> {
        let mut points = shot.edges(self.area, POINTS);
        points.retain(|&(x, y, _)| !self.pinned[y as usize * self.area.w + x as usize]);
        if points.len() < FEW {
            return Some(self.now);
        }
        let (w, h) = (self.w as i32, self.h as i32);
        let score = |x0: i32, y0: i32| -> f32 {
            let (mut same, mut inside) = (0, 0);
            for (i, &(x, y, v)) in points.iter().enumerate() {
                let (x, y) = (x + x0, y + y0);
                let at = (y * w + x) as usize;
                if x < 0 || y < 0 || x >= w || y >= h || !self.shown[at] {
                    continue;
                }
                inside += 1;
                same += usize::from(apart(self.soft[at], v) < ALIKE);
                // One pixel off, which a search in steps of two can be, thin letters agree in part only.
                if i > POINTS / 8 && same * 4 < inside {
                    return 0.0;
                }
            }
            match inside < FEW.max(points.len() / 4) {
                true => 0.0,
                false => same as f32 / inside as f32,
            }
        };
        let (x, y) = self.now;
        best(x - ASIDE..=x + ASIDE, y - ASIDE..=y + ASIDE, SEAM, score).or_else(|| {
            let (over, under) = (self.area.w as i32 / 2, self.area.h as i32 / 2);
            best(-over..=w - over, -under..=h - under, AGREE, score)
        })
    }

    pub fn size(&self) -> (usize, usize) {
        (self.w, self.h)
    }
}
