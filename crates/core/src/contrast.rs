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
    /// The pixels inside `r`, given in points.
    pub fn inside(&self, r: Rect) -> impl Iterator<Item = [u8; 3]> + '_ {
        let at = |v: f32, max: u32| ((v * self.per_point).round().max(0.0) as u32).min(max);
        let (x0, x1) = (at(r.x, self.w), at(r.x + r.w, self.w));
        let (y0, y1) = (at(r.y, self.h), at(r.y + r.h, self.h));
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

/// The grey nearest to `background` that reaches 4.5:1 on it, and which way from there more contrast lies.
pub fn readable_grey(background: [u8; 3]) -> (u8, &'static str) {
    let under = luminance(background);
    let reaches = |v: &u8| ratio(luminance([*v; 3]), under) >= AA;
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
    fn the_grey_offered_is_the_nearest_that_reaches_four_and_a_half() {
        assert_eq!(readable_grey(WHITE), (0x76, "darker"));
        assert_eq!(readable_grey([0x12; 3]), (0x7d, "lighter"));
    }
}
