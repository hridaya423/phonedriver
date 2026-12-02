//! Set-of-marks screenshots: boxes and `eN` labels drawn on a PNG.

use phonedriver_core::element::{Element, Ref};
use phonedriver_core::geometry::Rect;

/// A box on the picture, in image pixels, with the text to print at its corner.
#[derive(Debug, Clone, PartialEq)]
pub struct Mark {
    pub label: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

const COLORS: [[u8; 3]; 6] = [
    [230, 25, 75],
    [0, 130, 200],
    [60, 180, 75],
    [245, 130, 48],
    [145, 30, 180],
    [0, 128, 128],
];
const SCALE: usize = 2;
const GLYPH_W: usize = 3;
const GLYPH_H: usize = 5;

fn glyph(c: char) -> [u8; 5] {
    match c {
        '0' => [0b111, 0b101, 0b101, 0b101, 0b111],
        '1' => [0b010, 0b110, 0b010, 0b010, 0b111],
        '2' => [0b111, 0b001, 0b111, 0b100, 0b111],
        '3' => [0b111, 0b001, 0b111, 0b001, 0b111],
        '4' => [0b101, 0b101, 0b111, 0b001, 0b001],
        '5' => [0b111, 0b100, 0b111, 0b001, 0b111],
        '6' => [0b111, 0b100, 0b111, 0b101, 0b111],
        '7' => [0b111, 0b001, 0b001, 0b001, 0b001],
        '8' => [0b111, 0b101, 0b111, 0b101, 0b111],
        '9' => [0b111, 0b101, 0b111, 0b001, 0b111],
        'e' => [0b111, 0b101, 0b111, 0b100, 0b011],
        _ => [0; 5],
    }
}

pub(crate) struct Canvas {
    pub(crate) w: usize,
    pub(crate) h: usize,
    pub(crate) rgb: Vec<u8>,
}

impl Canvas {
    pub(crate) fn put(&mut self, x: i64, y: i64, c: [u8; 3]) {
        if x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h {
            let i = (y as usize * self.w + x as usize) * 3;
            self.rgb[i..i + 3].copy_from_slice(&c);
        }
    }

    pub(crate) fn fill(&mut self, x: i64, y: i64, w: usize, h: usize, c: [u8; 3]) {
        for dy in 0..h as i64 {
            for dx in 0..w as i64 {
                self.put(x + dx, y + dy, c);
            }
        }
    }

    pub(crate) fn outline(&mut self, x: i64, y: i64, w: usize, h: usize, c: [u8; 3]) {
        self.fill(x, y, w, 2, c);
        self.fill(x, y + h as i64 - 2, w, 2, c);
        self.fill(x, y, 2, h, c);
        self.fill(x + w as i64 - 2, y, 2, h, c);
    }

    pub(crate) fn label(&mut self, x: i64, y: i64, text: &str, c: [u8; 3]) {
        self.label_at(x, y, text, c, SCALE);
    }

    pub(crate) fn label_at(&mut self, x: i64, y: i64, text: &str, c: [u8; 3], scale: usize) {
        let n = text.chars().count();
        let (bw, bh) = (n * (GLYPH_W + 1) * scale + scale, (GLYPH_H + 2) * scale);
        self.fill(x, y, bw, bh, c);
        for (i, ch) in text.chars().enumerate() {
            let rows = glyph(ch);
            for (r, bits) in rows.iter().enumerate() {
                for col in 0..GLYPH_W {
                    if bits >> (GLYPH_W - 1 - col) & 1 == 1 {
                        let gx = x + (scale + i * (GLYPH_W + 1) * scale + col * scale) as i64;
                        let gy = y + ((r + 1) * scale) as i64;
                        self.fill(gx, gy, scale, scale, [255, 255, 255]);
                    }
                }
            }
        }
    }
}

/// Draws each mark's outline and label on the PNG `png` and returns the new PNG. Marks are clipped to the image.
pub fn draw_marks(png: &[u8], marks: &[Mark]) -> Result<Vec<u8>, String> {
    let mut canvas = decode(png)?;
    for (i, m) in marks.iter().enumerate() {
        let c = COLORS[i % COLORS.len()];
        let (x, y) = (m.x.round() as i64, m.y.round() as i64);
        let (mw, mh) = ((m.w.round() as usize).max(4), (m.h.round() as usize).max(4));
        canvas.outline(x, y, mw, mh, c);
        canvas.label(x, y, &m.label, c);
    }
    encode(canvas.w, canvas.h, &canvas.rgb)
}

/// The part of the PNG `png` that is `w` by `h` pixels from `x`,`y`, as a new PNG with its size. The part is cut to
/// the image.
pub fn crop(png: &[u8], x: u32, y: u32, w: u32, h: u32) -> Result<(u32, u32, Vec<u8>), String> {
    let canvas = decode(png)?;
    let (x, y) = (x as usize, y as usize);
    if x >= canvas.w || y >= canvas.h || w == 0 || h == 0 {
        return Err("none of it is in the picture".into());
    }
    let (w, h) = (
        (w as usize).min(canvas.w - x),
        (h as usize).min(canvas.h - y),
    );
    let mut rgb = Vec::with_capacity(w * h * 3);
    for row in y..y + h {
        let from = (row * canvas.w + x) * 3;
        rgb.extend_from_slice(&canvas.rgb[from..from + w * 3]);
    }
    Ok((w as u32, h as u32, encode(w, h, &rgb)?))
}

/// Points of screen kept around each control in a strip.
pub const TILE_MARGIN: f32 = 4.0;
/// The most points a tile shows on a side. A control larger than this is shown by its middle.
pub const TILE_CAP: u32 = 96;
/// The width, in pixels, at which a strip starts a new row.
pub const STRIP_WIDTH: u32 = 400;

/// One control of a strip: its ref and the part of the capture that shows it, in image pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct Tile {
    pub label: String,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// The tile for a control with these bounds on an image of `size`, or none when no pixel of it is in the image.
pub fn tile(label: &str, bounds: (f32, f32, f32, f32), size: (u32, u32)) -> Option<Tile> {
    let (x, y, w, h) = bounds;
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let left = (x - TILE_MARGIN).max(0.0).floor();
    let top = (y - TILE_MARGIN).max(0.0).floor();
    let right = (x + w + TILE_MARGIN).min(size.0 as f32).ceil();
    let bottom = (y + h + TILE_MARGIN).min(size.1 as f32).ceil();
    if x >= size.0 as f32 || y >= size.1 as f32 || x + w <= 0.0 || y + h <= 0.0 {
        return None;
    }
    let side = |from: f32, to: f32| {
        let len = to - from;
        let cap = TILE_CAP as f32;
        if len <= cap {
            (from as u32, len as u32)
        } else {
            ((from + (len - cap) / 2.0).floor() as u32, TILE_CAP)
        }
    };
    let (tx, tw) = side(left, right);
    let (ty, th) = side(top, bottom);
    Some(Tile {
        label: label.to_string(),
        x: tx,
        y: ty,
        w: tw,
        h: th,
    })
}

const FRAME: usize = 2;
const PAD: usize = 4;
const GAP: usize = 6;
const LABEL_GAP: usize = 3;
const LABEL_SCALE: usize = 3;

/// A picture of the tiles side by side, each in a frame with its label to the right of it, in rows that start a
/// new row past [`STRIP_WIDTH`]. Returns the width, height and PNG.
pub fn strip(png: &[u8], tiles: &[Tile]) -> Result<(u32, u32, Vec<u8>), String> {
    if tiles.is_empty() {
        return Err("a strip needs at least one tile".into());
    }
    let shot = decode(png)?;
    let cells: Vec<(usize, usize)> = tiles
        .iter()
        .map(|t| {
            let label = t.label.chars().count() * (GLYPH_W + 1) * LABEL_SCALE + LABEL_SCALE;
            (
                t.w as usize + 2 * FRAME + LABEL_GAP + label,
                t.h as usize + 2 * FRAME,
            )
        })
        .collect();
    let limit = STRIP_WIDTH as usize - 2 * PAD;
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut used = 0;
    for (i, (w, _)) in cells.iter().enumerate() {
        match rows.last_mut() {
            Some(row) if used + GAP + w <= limit => {
                row.push(i);
                used += GAP + w;
            }
            _ => {
                rows.push(vec![i]);
                used = *w;
            }
        }
    }
    let row_w =
        |row: &Vec<usize>| row.iter().map(|&i| cells[i].0).sum::<usize>() + GAP * (row.len() - 1);
    let row_h = |row: &Vec<usize>| row.iter().map(|&i| cells[i].1).max().unwrap_or(0);
    let width = rows.iter().map(row_w).max().unwrap_or(0) + 2 * PAD;
    let height = rows.iter().map(row_h).sum::<usize>() + GAP * (rows.len() - 1) + 2 * PAD;
    let mut out = Canvas {
        w: width,
        h: height,
        rgb: vec![255; width * height * 3],
    };
    let (mut y, mut n) = (PAD, 0);
    for row in &rows {
        let mut x = PAD;
        for &i in row {
            let (t, color) = (&tiles[i], COLORS[n % COLORS.len()]);
            n += 1;
            let (tw, th) = (t.w as usize, t.h as usize);
            out.fill(x as i64, y as i64, tw + 2 * FRAME, th + 2 * FRAME, color);
            for dy in 0..th {
                let sy = t.y as usize + dy;
                for dx in 0..tw {
                    let sx = t.x as usize + dx;
                    if sx < shot.w && sy < shot.h {
                        let from = (sy * shot.w + sx) * 3;
                        out.put(
                            (x + FRAME + dx) as i64,
                            (y + FRAME + dy) as i64,
                            [shot.rgb[from], shot.rgb[from + 1], shot.rgb[from + 2]],
                        );
                    }
                }
            }
            out.label_at(
                (x + tw + 2 * FRAME + LABEL_GAP) as i64,
                y as i64,
                &t.label,
                color,
                LABEL_SCALE,
            );
            x += cells[i].0 + GAP;
        }
        y += row_h(row) + GAP;
    }
    let bytes = encode(width, height, &out.rgb)?;
    Ok((width as u32, height as u32, bytes))
}

/// The strip of the controls `controls`, cut from the capture `png` (one pixel per point), and the refs in strip order.
/// A control with no pixel in the picture is left out; none when that leaves nothing.
#[derive(Debug, Clone, PartialEq)]
pub struct Strip {
    pub width: u32,
    pub height: u32,
    pub png: Vec<u8>,
    pub refs: Vec<Ref>,
}

pub fn unlabeled_strip(png: &[u8], controls: &[&Element]) -> Result<Option<Strip>, String> {
    let info = png::Decoder::new(std::io::Cursor::new(png))
        .read_info()
        .map_err(|e| e.to_string())?
        .info()
        .clone();
    let size = (info.width, info.height);
    let (refs, tiles): (Vec<Ref>, Vec<Tile>) = controls
        .iter()
        .filter_map(|e| {
            let b = e.bounds;
            tile(&e.r#ref.to_string(), (b.x, b.y, b.w, b.h), size).map(|t| (e.r#ref, t))
        })
        .unzip();
    if tiles.is_empty() {
        return Ok(None);
    }
    let (width, height, png) = strip(png, &tiles)?;
    Ok(Some(Strip {
        width,
        height,
        png,
        refs,
    }))
}

/// Pixels a detail sample covers on a side; a picture is one pixel per point.
const DETAIL_SAMPLE: usize = 4;
/// A sample has detail when its mean luma differs from the sample to its right or below by more than this, the
/// settle's own threshold.
const DETAIL_LEVELS: u8 = phonedriver_core::motion::CHANGED_LEVELS;
/// Samples with detail this many samples apart belong to one part.
const DETAIL_JOIN: usize = 3;
/// A part smaller than this on either side is left out: an icon is what `unlabeled` shows.
pub const PART_MIN: u32 = 40;
/// The most parts a picture is cut into, largest first.
pub const PARTS_MAX: usize = 4;
/// Pixels kept around each part.
const PART_MARGIN: u32 = 4;

/// The parts of a picture that hold detail no rectangle in `explained` covers, as `(x, y, w, h)` in pixels, largest
/// first (decision D224). Detail is a sample whose mean luma differs from a neighbour's: flat colour and soft
/// gradients have none, text, lines and pictures do.
pub fn unexplained(
    png: &[u8],
    explained: &[(f32, f32, f32, f32)],
) -> Result<Vec<(u32, u32, u32, u32)>, String> {
    let canvas = decode(png)?;
    let s = DETAIL_SAMPLE;
    let (cols, rows) = (canvas.w / s, canvas.h / s);
    if cols < 2 || rows < 2 {
        return Ok(Vec::new());
    }
    let mut mean = vec![0u8; cols * rows];
    for r in 0..rows {
        for c in 0..cols {
            let mut sum = 0u32;
            for y in r * s..(r + 1) * s {
                for x in c * s..(c + 1) * s {
                    let p = &canvas.rgb[(y * canvas.w + x) * 3..][..3];
                    sum += (77 * p[0] as u32 + 150 * p[1] as u32 + 29 * p[2] as u32) >> 8;
                }
            }
            mean[r * cols + c] = (sum / (s * s) as u32) as u8;
        }
    }
    let covered = |c: usize, r: usize| {
        let (x, y) = ((c * s + s / 2) as f32, (r * s + s / 2) as f32);
        explained
            .iter()
            .any(|&(ex, ey, ew, eh)| x >= ex && x < ex + ew && y >= ey && y < ey + eh)
    };
    let mut detail = vec![false; cols * rows];
    for r in 0..rows {
        for c in 0..cols {
            let m = mean[r * cols + c];
            let right = c + 1 < cols && m.abs_diff(mean[r * cols + c + 1]) > DETAIL_LEVELS;
            let below = r + 1 < rows && m.abs_diff(mean[(r + 1) * cols + c]) > DETAIL_LEVELS;
            detail[r * cols + c] = (right || below) && !covered(c, r);
        }
    }
    let mut seen = vec![false; cols * rows];
    let mut parts: Vec<(usize, usize, usize, usize, usize)> = Vec::new();
    for start in 0..cols * rows {
        if !detail[start] || seen[start] {
            continue;
        }
        seen[start] = true;
        let mut stack = vec![start];
        let (mut c0, mut r0, mut c1, mut r1, mut n) = (cols, rows, 0, 0, 0);
        while let Some(i) = stack.pop() {
            let (c, r) = (i % cols, i / cols);
            (c0, r0, c1, r1, n) = (c0.min(c), r0.min(r), c1.max(c), r1.max(r), n + 1);
            for nr in r.saturating_sub(DETAIL_JOIN)..(r + DETAIL_JOIN + 1).min(rows) {
                for nc in c.saturating_sub(DETAIL_JOIN)..(c + DETAIL_JOIN + 1).min(cols) {
                    let j = nr * cols + nc;
                    if detail[j] && !seen[j] {
                        seen[j] = true;
                        stack.push(j);
                    }
                }
            }
        }
        parts.push((c0, r0, c1, r1, n));
    }
    let (w, h) = (canvas.w as u32, canvas.h as u32);
    let mut out: Vec<(u32, u32, u32, u32)> = parts
        .into_iter()
        .map(|(c0, r0, c1, r1, _)| {
            let (x0, y0) = ((c0 * s) as u32, (r0 * s) as u32);
            let (x1, y1) = (((c1 + 1) * s) as u32, ((r1 + 1) * s) as u32);
            let (x0, y0) = (
                x0.saturating_sub(PART_MARGIN),
                y0.saturating_sub(PART_MARGIN),
            );
            let (x1, y1) = ((x1 + PART_MARGIN).min(w), (y1 + PART_MARGIN).min(h));
            (x0, y0, x1 - x0, y1 - y0)
        })
        .filter(|&(_, _, pw, ph)| pw >= PART_MIN && ph >= PART_MIN)
        .collect();
    out.sort_by_key(|&(_, _, pw, ph)| std::cmp::Reverse(pw * ph));
    out.truncate(PARTS_MAX);
    Ok(out)
}

pub(crate) fn decode(png: &[u8]) -> Result<Canvas, String> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
    decoder.set_transformations(png::Transformations::EXPAND);
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; reader.output_buffer_size().ok_or("the PNG is too large")?];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    if info.bit_depth != png::BitDepth::Eight {
        return Err("only 8-bit PNGs can be marked".into());
    }
    let channels = match info.color_type {
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Indexed => return Err("indexed PNGs cannot be marked".into()),
    };
    let (w, h) = (info.width as usize, info.height as usize);
    let mut rgb = Vec::with_capacity(w * h * 3);
    for px in buf[..w * h * channels].chunks(channels) {
        match channels {
            1 | 2 => rgb.extend_from_slice(&[px[0]; 3]),
            _ => rgb.extend_from_slice(&px[..3]),
        }
    }
    Ok(Canvas { w, h, rgb })
}

/// A PNG's width, height and pixels, three bytes each.
pub fn rgb(png: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let c = decode(png)?;
    Ok((c.w as u32, c.h as u32, c.rgb))
}

/// Pictures of a pair wider than this are shrunk by a whole factor.
const SIDE_MOST: usize = 640;
const SIDE_GAP: usize = 16;
const SIDE_BAR: [u8; 3] = [96, 96, 96];
const SIDE_BETWEEN: [u8; 3] = [128, 128, 128];

/// Two screens side by side, `old` left of `new`: the top `bar` rows of each painted out, so that a clock or a
/// battery is not shown as a change, and each of `regions`, in the pictures' pixels, boxed on both. Pictures wider
/// than 640 pixels are shrunk by a whole factor.
pub fn side_by_side(old: &[u8], new: &[u8], bar: u32, regions: &[Rect]) -> Result<Vec<u8>, String> {
    let (mut old, mut new) = (decode(old)?, decode(new)?);
    let by = old.w.max(new.w).div_ceil(SIDE_MOST).max(1);
    for screen in [&mut old, &mut new] {
        screen.fill(0, 0, screen.w, bar as usize, SIDE_BAR);
        *screen = shrunk(screen, by);
        for r in regions {
            let to = |v: f32| (v / by as f32).round() as i64;
            let (w, h) = (to(r.w) as usize + 4, to(r.h) as usize + 4);
            screen.outline(to(r.x) - 2, to(r.y) - 2, w, h, COLORS[0]);
        }
    }
    let (w, h) = (old.w + SIDE_GAP + new.w, old.h.max(new.h));
    let mut both = Canvas {
        w,
        h,
        rgb: SIDE_BETWEEN.repeat(w * h),
    };
    for (left, screen) in [(0, &old), (old.w + SIDE_GAP, &new)] {
        for y in 0..screen.h {
            let (from, to) = (y * screen.w * 3, (y * w + left) * 3);
            both.rgb[to..to + screen.w * 3].copy_from_slice(&screen.rgb[from..from + screen.w * 3]);
        }
    }
    encode(w, h, &both.rgb)
}

/// Each `by` by `by` block of pixels as its mean.
fn shrunk(screen: &Canvas, by: usize) -> Canvas {
    let (w, h) = (screen.w / by, screen.h / by);
    let mut rgb = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            for c in 0..3 {
                let sum: usize = (0..by * by)
                    .map(|i| {
                        usize::from(
                            screen.rgb[((y * by + i / by) * screen.w + x * by + i % by) * 3 + c],
                        )
                    })
                    .sum();
                rgb.push((sum / (by * by)) as u8);
            }
        }
    }
    Canvas { w, h, rgb }
}

pub(crate) fn encode(w: usize, h: usize, rgb: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, w as u32, h as u32);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .and_then(|mut wr| wr.write_image_data(rgb))
        .map_err(|e| e.to_string())?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gray(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let mut e = png::Encoder::new(&mut out, w, h);
        e.set_color(png::ColorType::Rgb);
        e.set_depth(png::BitDepth::Eight);
        e.write_header()
            .unwrap()
            .write_image_data(&vec![200; (w * h * 3) as usize])
            .unwrap();
        out
    }

    fn decode(png: &[u8]) -> (u32, u32, Vec<u8>) {
        let mut r = png::Decoder::new(std::io::Cursor::new(png))
            .read_info()
            .unwrap();
        let mut buf = vec![0; r.output_buffer_size().unwrap()];
        let i = r.next_frame(&mut buf).unwrap();
        (i.width, i.height, buf)
    }

    fn painted(w: usize, h: usize, squares: &[(usize, usize, usize)]) -> Vec<u8> {
        let mut rgb = vec![200u8; w * h * 3];
        for &(x0, y0, side) in squares {
            for y in y0..y0 + side {
                for x in x0..x0 + side {
                    let v = if (x / 8 + y / 8) % 2 == 0 { 20 } else { 230 };
                    rgb[(y * w + x) * 3..][..3].copy_from_slice(&[v, v, v]);
                }
            }
        }
        let mut out = Vec::new();
        let mut e = png::Encoder::new(&mut out, w as u32, h as u32);
        e.set_color(png::ColorType::Rgb);
        e.set_depth(png::BitDepth::Eight);
        e.write_header().unwrap().write_image_data(&rgb).unwrap();
        out
    }

    #[test]
    fn two_screens_stand_side_by_side_with_the_bar_painted_out_and_the_change_boxed() {
        let (old, new) = (painted(1200, 400, &[(0, 0, 40)]), gray(1200, 400));
        let region = Rect {
            x: 100.0,
            y: 200.0,
            w: 300.0,
            h: 100.0,
        };
        let png = side_by_side(&old, &new, 40, &[region]).unwrap();
        let (w, h, rgb) = decode(&png);
        assert_eq!((w, h), (600 + 16 + 600, 200));
        let at = |x: u32, y: u32| rgb[((y * w + x) * 3) as usize..][..3].to_vec();
        let (bar, red, screen) = (vec![96, 96, 96], vec![230, 25, 75], vec![200, 200, 200]);
        for right in [0, 616] {
            assert_eq!(at(right + 5, 5), bar, "{right}");
            assert_eq!(at(right + 599, 19), bar, "{right}");
            assert_eq!(at(right + 5, 25), screen, "{right}");
            assert_eq!(at(right + 48, 120), red, "{right}");
            assert_eq!(at(right + 120, 98), red, "{right}");
            assert_eq!(at(right + 201, 120), red, "{right}");
            assert_eq!(at(right + 120, 120), screen, "{right}");
        }
        let (w, h, _) = decode(&side_by_side(&gray(360, 800), &gray(360, 700), 0, &[]).unwrap());
        assert_eq!((w, h), (360 + 16 + 360, 800));
    }

    #[test]
    fn detail_that_no_element_explains_is_cut_out_with_its_origin() {
        let png = painted(200, 400, &[(40, 200, 96)]);
        let parts = unexplained(&png, &[]).unwrap();
        assert_eq!(parts, vec![(32, 192, 108, 108)]);
        let (x, y, w, h) = parts[0];
        let (cw, ch, _) = crop(&png, x, y, w, h).unwrap();
        assert_eq!((cw, ch), (108, 108));
    }

    #[test]
    fn a_flat_screen_or_detail_the_tree_explains_gives_no_part() {
        assert!(unexplained(&gray(200, 400), &[]).unwrap().is_empty());
        let png = painted(200, 400, &[(40, 200, 96)]);
        let explained = [(0.0, 180.0, 200.0, 140.0)];
        assert!(unexplained(&png, &explained).unwrap().is_empty());
    }

    #[test]
    fn an_icon_sized_patch_is_left_to_unlabeled() {
        let png = painted(200, 400, &[(40, 40, 24)]);
        assert!(unexplained(&png, &[]).unwrap().is_empty());
    }

    #[test]
    fn a_crop_keeps_the_pixels_of_its_part_and_is_cut_to_the_image() {
        let mut rgb = vec![0u8; 40 * 30 * 3];
        for y in 0..30usize {
            for x in 0..40usize {
                rgb[(y * 40 + x) * 3] = x as u8;
                rgb[(y * 40 + x) * 3 + 1] = y as u8;
            }
        }
        let mut whole = Vec::new();
        let mut e = png::Encoder::new(&mut whole, 40, 30);
        e.set_color(png::ColorType::Rgb);
        e.set_depth(png::BitDepth::Eight);
        e.write_header().unwrap().write_image_data(&rgb).unwrap();
        let (w, h, part) = crop(&whole, 10, 5, 8, 6).unwrap();
        assert_eq!((w, h), (8, 6));
        let (dw, dh, px) = decode(&part);
        assert_eq!((dw, dh), (8, 6));
        assert_eq!(&px[..3], [10, 5, 0], "the first pixel is the one at 10,5");
        assert_eq!(&px[px.len() - 3..], [17, 10, 0]);
        let (w, h, _) = crop(&whole, 35, 28, 20, 20).unwrap();
        assert_eq!((w, h), (5, 2), "cut to the image");
        assert!(
            crop(&whole, 40, 0, 5, 5).is_err(),
            "nothing of it is in the image"
        );
    }

    #[test]
    fn a_mark_draws_its_outline_and_label_and_leaves_the_inside_alone() {
        let marks = [Mark {
            label: "e12".into(),
            x: 20.0,
            y: 30.0,
            w: 100.0,
            h: 60.0,
        }];
        let out = draw_marks(&gray(200, 200), &marks).unwrap();
        let (w, h, px) = decode(&out);
        assert_eq!((w, h), (200, 200));
        let at = |x: usize, y: usize| px[(y * 200 + x) * 3..(y * 200 + x) * 3 + 3].to_vec();
        assert_eq!(at(70, 31), COLORS[0], "top edge");
        assert_eq!(at(119, 60), COLORS[0], "right edge");
        assert_eq!(at(70, 70), [200, 200, 200], "inside");
        assert_eq!(at(5, 5), [200, 200, 200], "outside");
        assert!(
            (22..50).any(|x| at(x, 35) == [255, 255, 255]),
            "label glyph pixels are white"
        );
    }

    #[test]
    fn marks_outside_the_picture_are_clipped_and_bad_input_is_an_error() {
        let marks = [Mark {
            label: "e1".into(),
            x: 190.0,
            y: 190.0,
            w: 100.0,
            h: 100.0,
        }];
        assert!(draw_marks(&gray(200, 200), &marks).is_ok());
        assert!(draw_marks(b"not a png", &marks).is_err());
    }

    fn screen(w: u32, h: u32, rect: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let mut rgb = Vec::new();
        for y in 0..h {
            for x in 0..w {
                rgb.extend_from_slice(&rect(x, y));
            }
        }
        let mut out = Vec::new();
        let mut e = png::Encoder::new(&mut out, w, h);
        e.set_color(png::ColorType::Rgb);
        e.set_depth(png::BitDepth::Eight);
        e.write_header().unwrap().write_image_data(&rgb).unwrap();
        out
    }

    #[test]
    fn a_tile_is_the_control_with_a_margin_cut_to_the_image() {
        let t = tile("e3", (100.0, 50.0, 48.0, 48.0), (411, 900)).unwrap();
        assert_eq!(
            (t.x, t.y, t.w, t.h),
            (96, 46, 56, 56),
            "4 points on every side"
        );
        let t = tile("e3", (0.0, 0.0, 48.0, 48.0), (411, 900)).unwrap();
        assert_eq!(
            (t.x, t.y, t.w, t.h),
            (0, 0, 52, 52),
            "cut at the screen's edge"
        );
        let t = tile("e3", (400.0, 890.0, 40.0, 40.0), (411, 900)).unwrap();
        assert_eq!((t.x + t.w, t.y + t.h), (411, 900), "cut at the far edge");
        assert!(tile("e3", (500.0, 0.0, 40.0, 40.0), (411, 900)).is_none());
        assert!(tile("e3", (10.0, 10.0, 0.0, 40.0), (411, 900)).is_none());
    }

    #[test]
    fn a_control_larger_than_the_cap_is_shown_by_its_middle() {
        let t = tile("e9", (0.0, 100.0, 411.0, 300.0), (411, 900)).unwrap();
        assert_eq!((t.w, t.h), (TILE_CAP, TILE_CAP));
        assert_eq!(
            (t.x, t.y),
            (411 / 2 - 48, 250 - 48),
            "centered on the control"
        );
        let t = tile("e9", (380.0, 100.0, 300.0, 40.0), (411, 900)).unwrap();
        assert!(t.x + t.w <= 411, "the window stays inside the image");
    }

    #[test]
    fn a_strip_keeps_each_tiles_pixels_and_puts_its_label_beside_them() {
        let shot = screen(200, 100, |x, y| [x as u8, y as u8, 7]);
        let tiles = [
            Tile {
                label: "e4".into(),
                x: 10,
                y: 20,
                w: 30,
                h: 30,
            },
            Tile {
                label: "e12".into(),
                x: 100,
                y: 40,
                w: 20,
                h: 40,
            },
        ];
        let (w, h, out) = strip(&shot, &tiles).unwrap();
        let (dw, dh, px) = decode(&out);
        assert_eq!((dw, dh), (w, h));
        let at = |x: usize, y: usize| px[(y * w as usize + x) * 3..][..3].to_vec();
        let find = |want: [u8; 3]| {
            (0..h as usize)
                .flat_map(|y| (0..w as usize).map(move |x| (x, y)))
                .find(|&(x, y)| at(x, y) == want)
        };
        let (x0, y0) = find([10, 20, 7]).expect("the first tile's top left pixel");
        assert_eq!(at(x0 + 29, y0 + 29), [39, 49, 7], "and its bottom right");
        let (x1, y1) = find([100, 40, 7]).expect("the second tile's top left pixel");
        assert!(
            x1 > x0 + 30 && y1 == y0 || y1 > y0 + 30,
            "after the first, left to right"
        );
        assert_eq!(at(x0 - 1, y0), COLORS[0], "framed in the first color");
        assert!(w < 200, "{w}x{h}");
    }

    #[test]
    fn a_strip_wraps_into_rows_past_its_width() {
        let shot = screen(300, 300, |_, _| [90, 90, 90]);
        let tiles: Vec<Tile> = (0..12)
            .map(|i| Tile {
                label: format!("e{}", i + 1),
                x: 0,
                y: 0,
                w: 56,
                h: 56,
            })
            .collect();
        let (w, h, _) = strip(&shot, &tiles).unwrap();
        assert!(w <= STRIP_WIDTH, "{w}");
        assert!(h > 56 * 2, "twelve tiles do not fit in two rows: {h}");
        let one = strip(&shot, &tiles[..1]).unwrap();
        assert!(one.0 < 100 && one.1 < 70, "{}x{}", one.0, one.1);
    }

    #[test]
    fn a_strip_of_nothing_or_of_a_bad_picture_is_an_error() {
        assert!(strip(&gray(50, 50), &[]).is_err());
        let t = [Tile {
            label: "e1".into(),
            x: 0,
            y: 0,
            w: 10,
            h: 10,
        }];
        assert!(strip(b"not a png", &t).is_err());
    }
}
