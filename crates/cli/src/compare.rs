//! What changed between two screenshots, as text: the regions whose pixels differ and the text that differs in them.

use phonedriver_core::error::Error;
use phonedriver_core::geometry::{Rect, Size};
use phonedriver_core::ocr::TextBox;

use crate::wire::Transient;

/// One picture as brightness, a byte a pixel.
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub luma: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TextChange {
    Changed { from: String, to: String, at: Rect },
    Added { text: String, at: Rect },
    Removed { text: String, at: Rect },
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Report {
    /// Changed regions in pixels of the pictures, top to bottom.
    pub regions: Vec<Rect>,
    /// The share of the picture inside changed cells, 0 to 1.
    pub share: f32,
    pub text: Vec<TextChange>,
    /// Why the text of the two pictures was not compared, when it was not.
    pub unread: Option<String>,
}

/// A cell is this many pixels on a side.
const CELL: usize = 8;

/// A cell has changed when its pixels differ by more than this on average, out of 255. Screenshots come out of a
/// video encoder, so two of one still screen are not equal: across 13 pairs from the API 37 emulator the largest
/// cell average was 2.6, and the smallest in a cell that had changed on the screen was 9.3.
const CHANGED: f32 = 4.0;

/// Text is read in a changed region only when some cell of it changed by more than this on average. Where the same
/// letters are drawn a little heavier or lighter (the video encoder sharpens a still picture in steps) many cells
/// pass `CHANGED` and none passes this: in the pair from GitHub's Linux runner (2026-12-01, run 46766071529) 153 cells
/// changed, the largest by 22.2, and Tesseract read `b5` as `bS` in one of the two. Another character put in the same
/// place changed a cell by 43 to 58.
const HEAVY: f32 = 30.0;

/// Changed cells this close together, counted in cells, are one region.
const NEAR: usize = 3;

const LINES: usize = 12;

pub fn decode(png: &[u8]) -> Result<Picture, String> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![
        0;
        reader
            .output_buffer_size()
            .ok_or("the picture is too large")?
    ];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let channels = info.color_type.samples();
    let luma = buf[..info.buffer_size()]
        .chunks_exact(channels)
        .map(|px| match channels {
            1 | 2 => px[0],
            _ => {
                ((299 * u32::from(px[0]) + 587 * u32::from(px[1]) + 114 * u32::from(px[2])) / 1000)
                    as u8
            }
        })
        .collect();
    Ok(Picture {
        width: info.width as usize,
        height: info.height as usize,
        luma,
    })
}

/// The regions where two pictures of one size differ, and the share of the picture that lies in changed cells.
pub fn regions(before: &Picture, after: &Picture) -> (Vec<Rect>, f32) {
    let (cols, rows) = (before.width.div_ceil(CELL), before.height.div_ceil(CELL));
    let mut changed = vec![false; cols * rows];
    let mut area = 0;
    for row in 0..rows {
        for col in 0..cols {
            let (x1, y1) = (
                ((col + 1) * CELL).min(before.width),
                ((row + 1) * CELL).min(before.height),
            );
            let mut sum = 0u32;
            for y in row * CELL..y1 {
                let line = y * before.width;
                for x in col * CELL..x1 {
                    sum += u32::from(before.luma[line + x].abs_diff(after.luma[line + x]));
                }
            }
            let pixels = (x1 - col * CELL) * (y1 - row * CELL);
            if sum as f32 > CHANGED * pixels as f32 {
                changed[row * cols + col] = true;
                area += pixels;
            }
        }
    }
    let mut seen = vec![false; cols * rows];
    let mut found = Vec::new();
    for start in 0..cols * rows {
        if !changed[start] || seen[start] {
            continue;
        }
        seen[start] = true;
        let mut open = vec![start];
        let (mut c0, mut r0, mut c1, mut r1) = (cols, rows, 0, 0);
        while let Some(cell) = open.pop() {
            let (row, col) = (cell / cols, cell % cols);
            (c0, r0, c1, r1) = (c0.min(col), r0.min(row), c1.max(col), r1.max(row));
            for r in row.saturating_sub(NEAR)..(row + NEAR + 1).min(rows) {
                for c in col.saturating_sub(NEAR)..(col + NEAR + 1).min(cols) {
                    let next = r * cols + c;
                    if changed[next] && !seen[next] {
                        seen[next] = true;
                        open.push(next);
                    }
                }
            }
        }
        let (x1, y1) = (
            ((c1 + 1) * CELL).min(before.width),
            ((r1 + 1) * CELL).min(before.height),
        );
        let mut region = Rect {
            x: (c0 * CELL) as f32,
            y: (r0 * CELL) as f32,
            w: (x1 - c0 * CELL) as f32,
            h: (y1 - r0 * CELL) as f32,
        };
        while let Some(i) = found.iter().position(|f: &Rect| f.clip(region).is_some()) {
            region = region.union(found.swap_remove(i));
        }
        found.push(region);
    }
    found.sort_by(|a, b| {
        (a.y, a.x)
            .partial_cmp(&(b.y, b.x))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    (found, area as f32 / (before.width * before.height) as f32)
}

/// The regions in which some cell changed by more than `HEAVY` on average: where another character can have been drawn.
pub fn heavy(before: &Picture, after: &Picture, regions: &[Rect]) -> Vec<Rect> {
    let mean = |col: usize, row: usize| {
        let (x1, y1) = (
            ((col + 1) * CELL).min(before.width),
            ((row + 1) * CELL).min(before.height),
        );
        let mut sum = 0u32;
        for y in row * CELL..y1 {
            for x in col * CELL..x1 {
                let at = y * before.width + x;
                sum += u32::from(before.luma[at].abs_diff(after.luma[at]));
            }
        }
        sum as f32 / ((x1 - col * CELL) * (y1 - row * CELL)) as f32
    };
    regions
        .iter()
        .copied()
        .filter(|r| {
            let (c0, r0) = (r.x as usize / CELL, r.y as usize / CELL);
            let (c1, r1) = (
                ((r.x + r.w) as usize).div_ceil(CELL),
                ((r.y + r.h) as usize).div_ceil(CELL),
            );
            (r0..r1).any(|row| (c0..c1).any(|col| mean(col, row) > HEAVY))
        })
        .collect()
}

fn overlap(a: Rect, b: Rect) -> f32 {
    a.clip(b).map_or(0.0, |i| i.area() / a.area().min(b.area()))
}

fn touches(b: Rect, regions: &[Rect]) -> bool {
    regions
        .iter()
        .any(|r| b.clip(*r).is_some_and(|i| i.area() > 0.0))
}

/// A status bar's icons are read as marks beside its text (`9:20` and then `9:20 •` when a notification dot came),
/// so text is the same when its letters and digits are.
fn letters(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).collect()
}

/// A time as a status bar shows it (`9:41`, `21:05`, `9:41 PM`), with any icon read beside it.
fn clock(text: &str) -> bool {
    let t = text.trim_matches(|c: char| !c.is_ascii_alphanumeric());
    let t = ["AM", "PM", "am", "pm"]
        .iter()
        .find_map(|s| t.strip_suffix(s))
        .unwrap_or(t)
        .trim_end();
    t.split_once(':').is_some_and(|(h, m)| {
        (1..=2).contains(&h.len())
            && m.len() == 2
            && h.chars().chain(m.chars()).all(|c| c.is_ascii_digit())
    })
}

/// Leaves out a status bar clock that moved (a time read in the top tenth of a picture `height` pixels high) and the
/// regions it was the only text change in: two screenshots of one screen taken a minute apart differ there.
pub fn without_clock(mut report: Report, height: f32) -> Report {
    let ticked = |c: &TextChange| {
        let at = at(c);
        at.y + at.h / 2.0 < height / 10.0
            && match c {
                TextChange::Changed { from, to, .. } => clock(from) && clock(to),
                TextChange::Added { text, .. } | TextChange::Removed { text, .. } => clock(text),
            }
    };
    let (clocks, text): (Vec<_>, Vec<_>) = report.text.into_iter().partition(ticked);
    report.regions.retain(|r| {
        let r = std::slice::from_ref(r);
        !clocks.iter().any(|c| touches(at(c), r)) || text.iter().any(|c| touches(at(c), r))
    });
    report.text = text;
    report
}

/// Leaves out what changed wholly inside the top `top` pixels of the pictures, where the system's status bar is: its
/// clock, notification icons and battery change on their own between two screenshots of one app screen.
/// Paints `area` of a picture black, so that two pictures cannot differ in it.
fn flatten(picture: &mut Picture, area: Rect) {
    let (left, right, top, bottom) = pixels_of(area, picture.width, picture.height);
    for row in top..bottom {
        let at = row * picture.width;
        picture.luma[at + left..at + right].fill(0);
    }
}

fn below(mut report: Report, top: f32) -> Report {
    let above = |r: Rect| r.y + r.h <= top;
    report.text.retain(|c| !above(at(c)));
    report.regions.retain(|r| !above(*r));
    report
}

fn at(change: &TextChange) -> Rect {
    match change {
        TextChange::Changed { at, .. }
        | TextChange::Added { at, .. }
        | TextChange::Removed { at, .. } => *at,
    }
}

/// The text that differs inside the changed regions. Text read differently where no pixel changed is the reader's
/// own variation and is left out.
pub fn text_changes(before: &[TextBox], after: &[TextBox], regions: &[Rect]) -> Vec<TextChange> {
    let mut out = Vec::new();
    let mut matched = vec![false; before.len()];
    for a in after {
        let was = before
            .iter()
            .position(|b| overlap(a.bounds, b.bounds) > 0.5);
        if let Some(i) = was {
            matched[i] = true;
        }
        if !touches(a.bounds, regions) {
            continue;
        }
        match was {
            Some(i) if letters(&before[i].text) == letters(&a.text) => {}
            Some(i) => out.push(TextChange::Changed {
                from: before[i].text.clone(),
                to: a.text.clone(),
                at: a.bounds,
            }),
            None => out.push(TextChange::Added {
                text: a.text.clone(),
                at: a.bounds,
            }),
        }
    }
    for (b, _) in before
        .iter()
        .zip(&matched)
        .filter(|(b, m)| !**m && touches(b.bounds, regions))
    {
        out.push(TextChange::Removed {
            text: b.text.clone(),
            at: b.bounds,
        });
    }
    out.sort_by(|a, b| {
        (at(a).y, at(a).x)
            .partial_cmp(&(at(b).y, at(b).x))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

/// The text boxes whose middle lies in none of the areas `skip`.
fn outside(boxes: Vec<TextBox>, skip: &[Rect]) -> Vec<TextBox> {
    boxes
        .into_iter()
        .filter(|t| {
            let (x, y) = (t.bounds.x + t.bounds.w / 2.0, t.bounds.y + t.bounds.h / 2.0);
            !skip
                .iter()
                .any(|r| x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h)
        })
        .collect()
}

/// The PNG text chunk a kept screen says its keyboard and toasts in.
const TRANSIENT: &str = "phonedriver:transient";

/// The picture with `areas` written into it, so that a picture put in a kept one's place brings its own.
pub fn with_transient(png: &[u8], areas: &[Transient]) -> Vec<u8> {
    const AFTER_HEADER: usize = 33;
    let Ok(json) = serde_json::to_string(areas) else {
        return png.to_vec();
    };
    if areas.is_empty() || png.len() < AFTER_HEADER {
        return png.to_vec();
    }
    let mut chunk = b"tEXt".to_vec();
    chunk.extend_from_slice(TRANSIENT.as_bytes());
    chunk.push(0);
    chunk.extend_from_slice(json.as_bytes());
    let length = (chunk.len() - 4) as u32;
    let mut out = png[..AFTER_HEADER].to_vec();
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(&chunk);
    out.extend_from_slice(&crc32(&chunk).to_be_bytes());
    out.extend_from_slice(&png[AFTER_HEADER..]);
    out
}

/// The areas [`with_transient`] wrote into a picture, none for a picture without them.
pub fn transient_of(png: &[u8]) -> Vec<Transient> {
    let Ok(reader) = png::Decoder::new(std::io::Cursor::new(png)).read_info() else {
        return Vec::new();
    };
    reader
        .info()
        .uncompressed_latin1_text
        .iter()
        .find(|t| t.keyword == TRANSIENT)
        .and_then(|t| serde_json::from_str(&t.text).ok())
        .unwrap_or_default()
}

fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0u32, |crc, &b| {
        (0..8).fold(crc ^ u32::from(b), |c, _| {
            (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg())
        })
    })
}

/// The transient kind of a caret whose place the device gave.
pub const CARET: &str = "caret";
/// The transient kind of a focused field with nothing in it, whose caret's place is not known.
pub const EMPTY_FIELD: &str = "empty field";

/// A caret is no wider than this in a screenshot's pixels, with the edges the video encoder leaves beside it.
const CARET_WIDE: usize = 8;

/// The two pictures with their carets painted over, each at its own place, so that a letter standing where the other
/// picture's caret is stays a difference. A picture that noted none (one kept before carets were noted, or a field
/// that gave no place) is painted at the other's. In a focused field with nothing in it, the caret is what differs
/// there when that is one thin upright bar.
pub fn without_carets(
    before: &[u8],
    noted: &[Transient],
    after: &[u8],
    now: &[Transient],
) -> (Vec<u8>, Vec<u8>) {
    let carets = |areas: &[Transient]| -> Vec<Rect> { areas_of(areas, CARET) };
    let (mut first, mut second) = (carets(noted), carets(now));
    if first.is_empty() {
        first.clone_from(&second);
    }
    if second.is_empty() {
        second.clone_from(&first);
    }
    if first.is_empty()
        && let (Some(&field), Ok(b), Ok(a)) = (
            areas_of(now, EMPTY_FIELD).first(),
            decode(before),
            decode(after),
        )
    {
        let bar = bar_in(&b, &a, field);
        first.extend(bar);
        second.extend(bar);
    }
    (painted(before, &first), painted(after, &second))
}

fn areas_of(areas: &[Transient], kind: &str) -> Vec<Rect> {
    areas
        .iter()
        .filter(|t| t.kind == kind)
        .map(|t| Rect {
            x: t.x,
            y: t.y,
            w: t.w,
            h: t.h,
        })
        .collect()
}

/// The strip of `field` that holds every column in which several of its pixels differ strongly, when it is thin.
fn bar_in(before: &Picture, after: &Picture, field: Rect) -> Option<Rect> {
    if (before.width, before.height) != (after.width, after.height) {
        return None;
    }
    let (left, right, top, bottom) = pixels_of(field, before.width, before.height);
    let strong = |x: usize| {
        (top..bottom)
            .filter(|y| {
                let at = y * before.width + x;
                before.luma[at].abs_diff(after.luma[at]) > 48
            })
            .count()
            >= 6
    };
    let mut columns = (left..right).filter(|&x| strong(x));
    let lo = columns.next()?;
    let hi = columns.next_back().unwrap_or(lo);
    (hi - lo < CARET_WIDE).then(|| Rect {
        x: lo.saturating_sub(1) as f32,
        y: top as f32,
        w: (hi - lo + 3) as f32,
        h: (bottom - top) as f32,
    })
}

/// `area` in a picture's own columns and rows: left, right, top, bottom.
fn pixels_of(area: Rect, width: usize, height: usize) -> (usize, usize, usize, usize) {
    let clamp = |v: f32, most: usize| (v.max(0.0) as usize).min(most);
    (
        clamp(area.x, width),
        clamp(area.x + area.w, width),
        clamp(area.y, height),
        clamp(area.y + area.h, height),
    )
}

/// The picture with each of `areas` filled, row by row, with the pixel just right of it (left of it at the picture's
/// edge). A picture that cannot be read comes back as it is, for the comparison to say so.
fn painted(png: &[u8], areas: &[Rect]) -> Vec<u8> {
    if areas.is_empty() {
        return png.to_vec();
    }
    let paint = || -> Option<Vec<u8>> {
        let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info().ok()?;
        let mut buf = vec![0; reader.output_buffer_size()?];
        let info = reader.next_frame(&mut buf).ok()?;
        buf.truncate(info.buffer_size());
        let (width, height) = (info.width as usize, info.height as usize);
        let size = info.color_type.samples();
        for &area in areas {
            let (left, right, top, bottom) = pixels_of(area, width, height);
            let from = if right < width {
                right
            } else {
                left.checked_sub(1)?
            };
            for y in top..bottom {
                let row = &mut buf[y * width * size..(y + 1) * width * size];
                for x in left..right {
                    row.copy_within(from * size..(from + 1) * size, x * size);
                }
            }
        }
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, info.width, info.height);
        encoder.set_color(info.color_type);
        encoder.set_depth(info.bit_depth);
        encoder.set_compression(png::Compression::Fast);
        encoder.write_header().ok()?.write_image_data(&buf).ok()?;
        Some(out)
    };
    paint().unwrap_or_else(|| png.to_vec())
}

/// Compares two PNG screenshots of one size. Text is read from both only when pixels differ.
/// True when no pixels below the top `top` changed between two pictures of one screen.
pub fn still(before_png: &[u8], after_png: &[u8], top: f32) -> Result<bool, String> {
    still_without(before_png, after_png, top, &[])
}

/// As [`still`], with the areas `skip` left out too.
pub fn still_without(
    before_png: &[u8],
    after_png: &[u8],
    top: f32,
    skip: &[Rect],
) -> Result<bool, String> {
    let (mut before, mut after) = (decode(before_png)?, decode(after_png)?);
    if (before.width, before.height) != (after.width, after.height) {
        return Ok(false);
    }
    for &area in skip {
        flatten(&mut before, area);
        flatten(&mut after, area);
    }
    let (regions, share) = regions(&before, &after);
    Ok(below(
        Report {
            regions,
            share,
            ..Report::default()
        },
        top,
    )
    .regions
    .is_empty())
}

/// What changed between two pictures of one screen, leaving out the top `top` pixels (the status bar's, or none).
pub fn compare(before_png: &[u8], after_png: &[u8], top: f32) -> Result<Report, String> {
    compare_without(before_png, after_png, top, &[])
}

/// As [`compare`], with the areas `skip` (a strip the system draws along the bottom, the keyboard, a toast) left out
/// too.
pub fn compare_without(
    before_png: &[u8],
    after_png: &[u8],
    top: f32,
    skip: &[Rect],
) -> Result<Report, String> {
    let mut before =
        decode(before_png).map_err(|e| format!("the first picture cannot be read: {e}"))?;
    let mut after =
        decode(after_png).map_err(|e| format!("the second picture cannot be read: {e}"))?;
    if (before.width, before.height) != (after.width, after.height) {
        return Err(format!(
            "the pictures are {}x{} and {}x{}; compare two screenshots of one device",
            before.width, before.height, after.width, after.height
        ));
    }
    for &area in skip {
        flatten(&mut before, area);
        flatten(&mut after, area);
    }
    let (regions, share) = regions(&before, &after);
    let mut report = below(
        Report {
            regions,
            share,
            ..Report::default()
        },
        top,
    );
    if report.regions.is_empty() {
        return Ok(report);
    }
    let screen = Size {
        w: before.width as f32,
        h: before.height as f32,
    };
    let read = |png: &[u8]| -> Result<Vec<TextBox>, Error> {
        crate::ocr::recognize(png, screen).map(|boxes| outside(boxes, skip))
    };
    match (read(before_png), read(after_png)) {
        (Ok(b), Ok(a)) => {
            report.text = text_changes(&b, &a, &heavy(&before, &after, &report.regions));
            report = below(without_clock(report, screen.h), top);
        }
        (Err(e), _) | (_, Err(e)) => report.unread = Some(e.to_string()),
    }
    Ok(report)
}

fn place(r: Rect) -> String {
    format!(
        "{},{}",
        (r.x + r.w / 2.0).round(),
        (r.y + r.h / 2.0).round()
    )
}

/// `same`, or a first line with the size of the change, a line for each text change (`~`, `+`, `-`, with the
/// point to tap) and a line for each region where no text changed.
pub fn render(report: &Report) -> String {
    if report.regions.is_empty() {
        return "same".into();
    }
    let n = report.regions.len();
    let mut lines = vec![format!(
        "changed: {n} region{}, {:.1}% of the screen",
        if n == 1 { "" } else { "s" },
        report.share * 100.0
    )];
    let mut body: Vec<String> = report
        .text
        .iter()
        .map(|c| match c {
            TextChange::Changed { from, to, at } => {
                format!("~ {from:?} → {to:?} at {}", place(*at))
            }
            TextChange::Added { text, at } => format!("+ {text:?} at {}", place(*at)),
            TextChange::Removed { text, at } => format!("- {text:?} at {}", place(*at)),
        })
        .collect();
    let silent = report.regions.iter().filter(|r| {
        !report
            .text
            .iter()
            .any(|c| touches(at(c), std::slice::from_ref(r)))
    });
    body.extend(silent.map(|r| {
        let note = if report.unread.is_some() {
            ""
        } else {
            " (no text changed)"
        };
        format!("region {},{} {}x{}{note}", r.x, r.y, r.w, r.h)
    }));
    let more = body.len().saturating_sub(LINES);
    lines.extend(body.into_iter().take(LINES));
    if more > 0 {
        lines.push(format!("and {more} more"));
    }
    if let Some(why) = &report.unread {
        lines.push(format!("text not compared: {why}"));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(width: usize, height: usize, shade: u8) -> Picture {
        Picture {
            width,
            height,
            luma: vec![shade; width * height],
        }
    }

    fn painted(mut p: Picture, x: usize, y: usize, w: usize, h: usize, shade: u8) -> Picture {
        for row in y..y + h {
            for col in x..x + w {
                p.luma[row * p.width + col] = shade;
            }
        }
        p
    }

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    fn text(s: &str, x: f32, y: f32) -> TextBox {
        TextBox {
            text: s.into(),
            bounds: rect(x, y, 60.0, 16.0),
            confidence: 1.0,
        }
    }

    #[test]
    fn two_pictures_that_differ_by_encoder_noise_are_the_same() {
        let before = flat(160, 320, 200);
        let mut after = before.clone();
        for (i, v) in after.luma.iter_mut().enumerate() {
            *v = v.wrapping_add((i % 3) as u8);
        }
        assert_eq!(regions(&before, &after), (vec![], 0.0));
    }

    #[test]
    fn a_changed_patch_is_one_region_with_its_bounds_and_its_share_of_the_picture() {
        let before = flat(160, 320, 200);
        let after = painted(before.clone(), 16, 32, 48, 16, 20);
        let (found, share) = regions(&before, &after);
        assert_eq!(found, vec![rect(16.0, 32.0, 48.0, 16.0)]);
        assert!(
            (share - (48.0 * 16.0) / (160.0 * 320.0)).abs() < 1e-6,
            "{share}"
        );
    }

    #[test]
    fn patches_far_apart_are_two_regions_and_patches_close_together_are_one() {
        let before = flat(160, 320, 200);
        let far = painted(
            painted(before.clone(), 8, 8, 16, 16, 20),
            8,
            200,
            16,
            16,
            20,
        );
        assert_eq!(regions(&before, &far).0.len(), 2);
        let near = painted(painted(before.clone(), 8, 8, 16, 16, 20), 40, 8, 16, 16, 20);
        assert_eq!(regions(&before, &near).0, vec![rect(8.0, 8.0, 48.0, 16.0)]);
    }

    #[test]
    fn a_change_inside_the_bounds_of_another_is_reported_with_it() {
        let before = flat(320, 320, 200);
        let mut after = painted(before.clone(), 152, 152, 16, 16, 20);
        for (x, y, w, h) in [
            (40, 40, 240, 8),
            (40, 272, 240, 8),
            (40, 40, 8, 240),
            (272, 40, 8, 240),
        ] {
            after = painted(after, x, y, w, h, 20);
        }
        assert_eq!(
            regions(&before, &after).0,
            vec![rect(40.0, 40.0, 240.0, 240.0)]
        );
    }

    #[test]
    fn text_is_compared_only_where_the_pixels_changed() {
        let before = [
            text("Save", 100.0, 200.0),
            text("Draft", 10.0, 40.0),
            text("Title", 10.0, 10.0),
        ];
        let after = [
            text("Saved", 100.0, 200.0),
            text("All changes saved", 100.0, 240.0),
            text("Tit1e", 10.0, 10.0),
        ];
        let changed = [rect(90.0, 190.0, 100.0, 80.0), rect(0.0, 36.0, 100.0, 24.0)];
        let dotted = [text("9:20 •", 100.0, 200.0)];
        assert_eq!(
            text_changes(&[text("9:20", 100.0, 200.0)], &dotted, &changed),
            vec![]
        );
        assert_eq!(
            text_changes(&before, &after, &changed),
            vec![
                TextChange::Removed {
                    text: "Draft".into(),
                    at: rect(10.0, 40.0, 60.0, 16.0)
                },
                TextChange::Changed {
                    from: "Save".into(),
                    to: "Saved".into(),
                    at: rect(100.0, 200.0, 60.0, 16.0)
                },
                TextChange::Added {
                    text: "All changes saved".into(),
                    at: rect(100.0, 240.0, 60.0, 16.0)
                },
            ]
        );
    }

    #[test]
    fn a_region_is_read_for_text_only_where_a_cell_changed_heavily() {
        let before = flat(160, 320, 220);
        let lighter = painted(before.clone(), 16, 32, 48, 16, 200);
        let weighed = painted(
            painted(before.clone(), 16, 32, 48, 16, 205),
            100,
            200,
            16,
            16,
            20,
        );
        let regions = |after: &Picture| regions(&before, after).0;
        assert_eq!(regions(&lighter).len(), 1);
        assert_eq!(heavy(&before, &lighter, &regions(&lighter)), vec![]);
        assert_eq!(
            heavy(&before, &weighed, &regions(&weighed)),
            vec![rect(96.0, 200.0, 24.0, 16.0)]
        );
    }

    #[test]
    fn a_status_bar_clock_that_moved_is_left_out_and_a_time_lower_down_is_not() {
        let bar = rect(16.0, 16.0, 120.0, 40.0);
        let lower = rect(0.0, 400.0, 400.0, 80.0);
        let report = Report {
            regions: vec![bar, lower],
            share: 0.05,
            text: vec![
                TextChange::Changed {
                    from: "9:41".into(),
                    to: "9:42 •".into(),
                    at: rect(24.0, 24.0, 60.0, 16.0),
                },
                TextChange::Changed {
                    from: "10:30".into(),
                    to: "10:31".into(),
                    at: rect(20.0, 420.0, 60.0, 16.0),
                },
            ],
            unread: None,
        };
        let left = without_clock(report, 800.0);
        assert_eq!(left.regions, vec![lower]);
        assert_eq!(left.text.len(), 1);
        assert!(matches!(&left.text[0], TextChange::Changed { from, .. } if from == "10:30"));

        let ticked = Report {
            regions: vec![bar],
            text: vec![TextChange::Added {
                text: "12:05 PM".into(),
                at: rect(24.0, 24.0, 60.0, 16.0),
            }],
            ..Report::default()
        };
        assert_eq!(render(&without_clock(ticked, 800.0)), "same");

        let words = Report {
            regions: vec![bar],
            text: vec![TextChange::Changed {
                from: "Wi-Fi".into(),
                to: "Wi-Fi 2".into(),
                at: rect(24.0, 24.0, 60.0, 16.0),
            }],
            ..Report::default()
        };
        assert_eq!(without_clock(words.clone(), 800.0), words);
        for not_a_time in ["9:4", "123:45", "9:41:30", "ab:cd", "9.41"] {
            assert!(!clock(not_a_time), "{not_a_time}");
        }
    }

    #[test]
    fn what_changed_inside_the_status_bar_is_left_out_and_what_reaches_below_it_is_not() {
        let icon = rect(336.0, 16.0, 48.0, 16.0);
        let title = rect(0.0, 40.0, 400.0, 40.0);
        let report = Report {
            regions: vec![rect(40.0, 16.0, 24.0, 24.0), icon, title],
            share: 0.05,
            text: vec![
                TextChange::Added {
                    text: "O".into(),
                    at: rect(44.0, 18.0, 14.0, 14.0),
                },
                TextChange::Changed {
                    from: "Inbox".into(),
                    to: "Inbox 2".into(),
                    at: rect(20.0, 44.0, 120.0, 32.0),
                },
            ],
            unread: None,
        };
        let left = below(report, 52.0);
        assert_eq!(left.regions, vec![title]);
        assert_eq!(left.text.len(), 1);
        assert!(matches!(&left.text[0], TextChange::Changed { from, .. } if from == "Inbox"));

        let only_bar = Report {
            regions: vec![icon],
            text: vec![TextChange::Added {
                text: "O".into(),
                at: icon,
            }],
            ..Report::default()
        };
        assert_eq!(render(&below(only_bar, 52.0)), "same");
    }

    #[test]
    fn the_report_reads_like_a_snapshot_diff() {
        assert_eq!(render(&Report::default()), "same");
        let report = Report {
            regions: vec![rect(0.0, 36.0, 100.0, 24.0), rect(90.0, 190.0, 100.0, 80.0)],
            share: 0.0412,
            text: vec![
                TextChange::Changed {
                    from: "Save".into(),
                    to: "Saved".into(),
                    at: rect(100.0, 200.0, 60.0, 16.0),
                },
                TextChange::Added {
                    text: "All changes saved".into(),
                    at: rect(10.0, 240.0, 60.0, 16.0),
                },
            ],
            unread: None,
        };
        assert_eq!(
            render(&report),
            "changed: 2 regions, 4.1% of the screen\n\
             ~ \"Save\" → \"Saved\" at 130,208\n\
             + \"All changes saved\" at 40,248\n\
             region 0,36 100x24 (no text changed)"
        );
    }

    fn png(p: &Picture) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut e = png::Encoder::new(&mut bytes, p.width as u32, p.height as u32);
        e.set_color(png::ColorType::Grayscale);
        e.write_header().unwrap().write_image_data(&p.luma).unwrap();
        bytes
    }

    #[test]
    fn a_picture_is_still_when_nothing_below_the_status_bar_moved() {
        let base = flat(64, 128, 200);
        let shot = png(&base);
        let icon = png(&painted(base.clone(), 40, 8, 8, 8, 0));
        let row = png(&painted(base, 40, 80, 8, 8, 0));
        assert!(still(&shot, &shot, 0.0).unwrap());
        assert!(!still(&shot, &icon, 0.0).unwrap());
        assert!(still(&shot, &icon, 24.0).unwrap());
        assert!(!still(&shot, &row, 24.0).unwrap());
        assert!(!still(&shot, &png(&flat(64, 64, 200)), 0.0).unwrap());
    }

    #[test]
    fn a_picture_keeps_the_areas_written_into_it_and_shows_what_it_showed() {
        let plain = png(&painted(flat(64, 64, 200), 8, 8, 8, 8, 0));
        let areas = vec![Transient {
            kind: "toast".into(),
            x: 1.0,
            y: 2.0,
            w: 3.0,
            h: 4.0,
        }];
        let kept = with_transient(&plain, &areas);
        assert_eq!(transient_of(&kept), areas);
        assert_eq!(decode(&kept).unwrap(), decode(&plain).unwrap());
        assert_eq!(transient_of(&plain), Vec::new());
        assert_eq!(with_transient(&plain, &[]), plain);
        assert_eq!(crc32(b"IEND"), 0xAE42_6082);
    }

    #[test]
    fn text_whose_middle_is_in_a_left_out_area_is_not_read() {
        let boxes = vec![text("pasted", 20.0, 200.0), text("Total", 20.0, 40.0)];
        let left = outside(boxes, &[rect(0.0, 180.0, 400.0, 80.0)]);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].text, "Total");
    }

    #[test]
    fn a_png_is_read_as_brightness_whatever_its_color_type() {
        let mut bytes = Vec::new();
        {
            let mut e = png::Encoder::new(&mut bytes, 2, 1);
            e.set_color(png::ColorType::Rgb);
            e.set_depth(png::BitDepth::Eight);
            let mut w = e.write_header().unwrap();
            w.write_image_data(&[255, 255, 255, 0, 0, 0]).unwrap();
        }
        let p = decode(&bytes).unwrap();
        assert_eq!((p.width, p.height, p.luma), (2, 1, vec![255, 0]));
        assert!(decode(b"not a png").is_err());
    }
}
