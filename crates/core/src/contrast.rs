//! The contrast of a text against its background, read from a screenshot's pixels, as WCAG 2 counts it (decision
//! D587). It knows no device: any two pictures can be measured with it.

use crate::geometry::Rect;

/// WCAG AA's least contrast for small text.
pub const AA: f32 = 4.5;
/// WCAG AA's least contrast for large text: 18 point, or 14 point bold, and over.
pub const AA_LARGE: f32 = 3.0;
/// The share of a box its background must fill for a contrast to mean anything.
const BACKGROUND_PART: f32 = 0.4;
/// Below this against the background, a pixel is the background.
const INK: f32 = 1.15;

/// A screenshot's pixels, three bytes each, row by row, and how many of them make a point.
pub struct Pixels {
    pub w: u32,
    pub h: u32,
    pub rgb: Vec<u8>,
    pub per_point: f32,
}

impl Pixels {
    fn at(&self, v: f32, max: u32) -> u32 {
        ((v * self.per_point).round().max(0.0) as u32).min(max)
    }

    /// How many pixels each row of [`Pixels::inside`] `r` has.
    pub fn columns(&self, r: Rect) -> usize {
        (self.at(r.x + r.w, self.w) - self.at(r.x, self.w)) as usize
    }

    /// The pixels inside `r`, given in points, row by row.
    pub fn inside(&self, r: Rect) -> impl Iterator<Item = [u8; 3]> + '_ {
        let (x0, x1) = (self.at(r.x, self.w), self.at(r.x + r.w, self.w));
        let (y0, y1) = (self.at(r.y, self.h), self.at(r.y + r.h, self.h));
        (y0..y1).flat_map(move |y| {
            (x0..x1).map(move |x| {
                let i = ((y * self.w + x) * 3) as usize;
                [self.rgb[i], self.rgb[i + 1], self.rgb[i + 2]]
            })
        })
    }
}

/// The contrast of the strongest ink in a box against the colour that fills it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Contrast {
    pub ratio: f32,
    pub background: [u8; 3],
}

/// A colour's relative luminance.
pub fn luminance(c: [u8; 3]) -> f32 {
    let channel = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.040_45 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(c[0]) + 0.7152 * channel(c[1]) + 0.0722 * channel(c[2])
}

/// The contrast ratio of two luminances, from 1 to 21.
pub fn ratio(a: f32, b: f32) -> f32 {
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// The contrast of what is drawn in `bounds` (a text's frame, or the box a text reader found it in) against its
/// background, or `None` where no one colour fills enough of the box to be the background (a photo, a gradient) or
/// nothing is drawn on it. The ink is the contrast the strongest pixels reach, so margins and the soft edges of
/// letters do not lower it.
pub fn measure(pixels: &Pixels, bounds: Rect) -> Option<Contrast> {
    let all: Vec<[u8; 3]> = pixels.inside(bounds).collect();
    let mut shades: std::collections::HashMap<[u8; 3], (u32, [u32; 3])> = Default::default();
    for c in &all {
        let shade = shades.entry([c[0] >> 3, c[1] >> 3, c[2] >> 3]).or_default();
        shade.0 += 1;
        for (sum, v) in shade.1.iter_mut().zip(c) {
            *sum += u32::from(*v);
        }
    }
    let (count, sum) = shades.values().max_by_key(|(n, _)| *n).copied()?;
    if (count as f32) < BACKGROUND_PART * all.len() as f32 {
        return None;
    }
    let background = sum.map(|s| (s / count) as u8);
    let under = luminance(background);
    let mut ink: Vec<f32> = all
        .iter()
        .map(|c| ratio(luminance(*c), under))
        .filter(|r| *r > INK)
        .collect();
    let enough = (all.len() / 200).max(12);
    if ink.len() < enough {
        return None;
    }
    ink.sort_by(|a, b| b.total_cmp(a));
    Some(Contrast {
        ratio: ink[enough - 1],
        background,
    })
}

/// Whether a text of this contrast passes WCAG AA: 4.5:1, or 3:1 for large text.
pub fn passes_aa(ratio: f32, large: bool) -> bool {
    ratio >= if large { AA_LARGE } else { AA }
}

/// The size of a line of text in points of type, and whether its strokes are as thick as a bold face's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Type {
    pub points: f32,
    pub bold: bool,
}

/// WCAG's large text is 18 point, or 14 point bold. A size read from pixels is good to about half a point.
const LARGE_PT: f32 = 17.45;
const LARGE_BOLD_PT: f32 = 13.45;
/// A stem this thick against the type's size is a bold face's. Rendered from Roboto and SF, the median stem is about
/// 0.09 of the size at weight 400, 0.11 to 0.12 at 500, 0.13 at 600 and 0.14 to 0.15 at 700.
const BOLD_STEM: f32 = 0.13;
/// A run of ink across more of the box than this is a line drawn under or through the text, not a letter.
const RULE: f32 = 0.6;

impl Type {
    /// Whether WCAG counts this as large text, which needs 3:1 where other text needs 4.5:1.
    pub fn large(self) -> bool {
        self.points >= LARGE_PT || self.bold && self.points >= LARGE_BOLD_PT
    }
}

/// How far the tallest letter of `text` stands above its baseline, as a part of the type's size, in the proportions
/// Roboto and SF share (what hangs below the baseline differs between them).
fn rise(text: &str) -> f32 {
    // Ideographs fill their square, with no baseline to stand on.
    if text.chars().any(|c| c >= '\u{2E80}') {
        return 0.92;
    }
    let any = |set: &str| text.chars().any(|c| set.contains(c));
    let above = if text.chars().any(|c| ('\u{C0}'..='\u{DE}').contains(&c)) {
        0.92
    } else if any("$") {
        0.81
    } else if any("()[]{}|") {
        0.77
    } else if any("bdfhkl/\\") {
        0.74
    } else if text.chars().any(|c| c.is_uppercase() || c.is_numeric()) || any("ij!?%&#@'\"") {
        0.72
    } else if any("t") {
        0.66
    } else {
        0.54
    };
    // Round letters and the soft edge of the lowest row.
    above + 0.01
}

fn hangs(text: &str) -> bool {
    text.chars().any(|c| "gjpqy()[]{}|$,;@Q/".contains(c))
}

/// The lowest row of a line's baseline holds at least this much of the ink of its fullest row; the rows of descenders
/// below it hold the strokes of a few letters.
const BASELINE: f32 = 0.45;

/// The size and weight of `text` as it is drawn in `bounds`, the box a text reader found it in, or `None` where
/// nothing is drawn there on one background.
pub fn type_of(pixels: &Pixels, bounds: Rect, text: &str) -> Option<Type> {
    let found = measure(pixels, bounds)?;
    let across = pixels.columns(bounds);
    if across == 0 {
        return None;
    }
    let all: Vec<[u8; 3]> = pixels.inside(bounds).collect();
    let away = |c: &[u8; 3]| -> u32 {
        (0..3)
            .map(|k| u32::from(c[k].abs_diff(found.background[k])))
            .sum()
    };
    let mut far: Vec<u32> = all.iter().map(away).collect();
    far.sort_unstable_by(|a, b| b.cmp(a));
    let full = far[(all.len() / 200).max(12).min(far.len()) - 1].max(1) as f32;
    let mut rows: Vec<f32> = Vec::new();
    let mut ink: Vec<f32> = Vec::new();
    let mut stems: Vec<f32> = Vec::new();
    for row in all.chunks(across) {
        let cover: Vec<f32> = row
            .iter()
            .map(|c| (away(c) as f32 / full).min(1.0))
            .collect();
        let runs: Vec<&[f32]> = cover
            .split(|v| *v < 0.1)
            .filter(|r| !r.is_empty())
            .collect();
        if runs.iter().any(|r| r.len() as f32 > RULE * across as f32) {
            rows.push(0.0);
            ink.push(0.0);
            continue;
        }
        rows.push(cover.iter().copied().fold(0.0, f32::max));
        ink.push(cover.iter().filter(|v| **v >= 0.1).sum());
        stems.extend(
            runs.iter()
                .filter(|r| r.iter().any(|v| *v >= 0.5))
                .map(|r| r.iter().sum::<f32>()),
        );
    }
    let first = rows.iter().position(|v| *v > 0.2)?;
    let last = if hangs(text) {
        let fullest = ink.iter().copied().fold(0.0, f32::max);
        ink.iter().rposition(|v| *v >= BASELINE * fullest)?
    } else {
        rows.iter().rposition(|v| *v > 0.2)?
    };
    let tall = if last > first {
        (last - first - 1) as f32 + rows[first] + rows[last]
    } else {
        rows[first]
    };
    stems.sort_by(f32::total_cmp);
    let stem = stems.get(stems.len() / 2).copied()?;
    let size = tall / rise(text);
    Some(Type {
        points: size / pixels.per_point,
        bold: stem / size >= BOLD_STEM,
    })
}

/// The grey nearest to `background` that reaches `target` on it, and which way from there more contrast lies.
pub fn readable_grey(background: [u8; 3], target: f32) -> (u8, &'static str) {
    let under = luminance(background);
    let reaches = |v: &u8| ratio(luminance([*v; 3]), under) >= target;
    if ratio(0.0, under) >= ratio(1.0, under) {
        let darker = (0..=255)
            .rev()
            .filter(|v| luminance([*v; 3]) < under)
            .find(reaches);
        (darker.unwrap_or(0), "darker")
    } else {
        let lighter = (0..=255)
            .filter(|v| luminance([*v; 3]) > under)
            .find(reaches);
        (lighter.unwrap_or(255), "lighter")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: [u8; 3] = [255; 3];
    const BOX: Rect = Rect {
        x: 0.0,
        y: 0.0,
        w: 100.0,
        h: 40.0,
    };

    fn picture(background: [u8; 3]) -> Pixels {
        Pixels {
            w: 200,
            h: 80,
            rgb: background.repeat(200 * 80),
            per_point: 2.0,
        }
    }

    fn paint(p: &mut Pixels, x: u32, y: u32, w: u32, h: u32, colour: [u8; 3]) {
        for row in y..y + h {
            for col in x..x + w {
                let i = ((row * p.w + col) * 3) as usize;
                p.rgb[i..i + 3].copy_from_slice(&colour);
            }
        }
    }

    fn text(background: [u8; 3], ink: [u8; 3]) -> Pixels {
        let mut p = picture(background);
        for col in (20..180).step_by(8) {
            paint(&mut p, col, 20, 2, 40, ink);
        }
        p
    }

    fn measured(background: [u8; 3], ink: [u8; 3]) -> f32 {
        measure(&text(background, ink), BOX).unwrap().ratio
    }

    #[test]
    fn a_text_measures_as_wcag_counts_it_and_passes_aa_by_its_size() {
        assert!((measured(WHITE, [0; 3]) - 21.0).abs() < 0.01);
        let faint = measured(WHITE, [0xbb; 3]);
        assert!((faint - 1.92).abs() < 0.01, "{faint}");
        assert!(!passes_aa(faint, true) && !passes_aa(faint, false));
        let small = measured(WHITE, [0x76; 3]);
        assert!(passes_aa(small, false) && passes_aa(small, true), "{small}");
        let large = measured(WHITE, [0x94; 3]);
        assert!(
            passes_aa(large, true) && !passes_aa(large, false),
            "{large}"
        );
        assert_eq!(
            measure(&text(WHITE, [0; 3]), BOX).unwrap().background,
            WHITE
        );
    }

    #[test]
    fn a_margin_around_a_filled_control_does_not_lower_what_its_text_measures() {
        let mut p = text([0xd6; 3], [0; 3]);
        paint(&mut p, 0, 0, 200, 12, WHITE);
        paint(&mut p, 0, 68, 200, 12, WHITE);
        let found = measure(&p, BOX).unwrap();
        assert_eq!(found.background, [0xd6; 3]);
        assert!(found.ratio > 13.0, "{}", found.ratio);
    }

    #[test]
    fn a_photo_and_an_empty_box_measure_nothing() {
        assert_eq!(measure(&picture(WHITE), BOX), None);
        let mut photo = picture(WHITE);
        for stripe in 0..8 {
            paint(&mut photo, 25 * stripe, 0, 25, 80, [30 * stripe as u8; 3]);
        }
        assert_eq!(measure(&photo, BOX), None);
    }

    #[test]
    fn the_grey_offered_is_the_nearest_that_reaches_the_ratio_asked_for() {
        assert_eq!(readable_grey(WHITE, AA), (0x76, "darker"));
        assert_eq!(readable_grey([0x12; 3], AA), (0x7d, "lighter"));
        assert_eq!(readable_grey(WHITE, AA_LARGE), (0x94, "darker"));
    }

    /// A line of upright strokes `tall` pixels high and `wide` thick, at two pixels a point.
    fn stems(tall: u32, wide: u32) -> Pixels {
        let mut p = picture(WHITE);
        for col in (20..180).step_by(12) {
            paint(&mut p, col, 10, wide, tall, [0; 3]);
        }
        p
    }

    #[test]
    fn a_texts_size_and_weight_are_read_from_how_tall_and_thick_its_strokes_are() {
        let of = |tall, wide, text| type_of(&stems(tall, wide), BOX, text).unwrap();
        // An ascender stands 0.75 of the type's size above the baseline.
        let body = of(26, 3, "Delighted");
        assert!((body.points - 17.3).abs() < 0.2 && !body.bold, "{body:?}");
        assert!(!body.large());
        assert!(of(28, 3, "Delighted").large());
        let heavy = of(21, 4, "Delighted");
        assert!((heavy.points - 14.0).abs() < 0.2 && heavy.bold, "{heavy:?}");
        assert!(heavy.large() && !of(21, 2, "Delighted").large());
        // The same ink is a larger type when its letters have no ascender.
        assert!(of(22, 2, "arrow").points > of(22, 2, "Delighted").points + 4.0);
        // The tails of two letters hang below the baseline the others stand on, and do not count.
        let mut tails = stems(26, 3);
        for col in [44, 92] {
            paint(&mut tails, col, 36, 3, 9, [0; 3]);
        }
        let hung = type_of(&tails, BOX, "Delighted").unwrap();
        assert!((hung.points - body.points).abs() < 0.1, "{hung:?}");
        let mut underlined = stems(26, 3);
        paint(&mut underlined, 4, 60, 192, 2, [0; 3]);
        let under = type_of(&underlined, BOX, "Delighted").unwrap();
        assert!((under.points - body.points).abs() < 0.1, "{under:?}");
        assert_eq!(type_of(&picture(WHITE), BOX, "Delighted"), None);
    }
}
