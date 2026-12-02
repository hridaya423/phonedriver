//! Tap heatmaps (decision D541): spots drawn over the screens the taps landed on.

use crate::marks::{Canvas, decode, encode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Taps that did something.
    Tap,
    /// A spot tapped, and nothing was drawn.
    Dead,
    /// Three or more taps within two seconds on one spot that changed nothing.
    Rage,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub x: f32,
    pub y: f32,
    pub taps: u32,
    pub kind: Kind,
}

/// One screen: its picture when a trace kept one, its size in points, and the spots on it.
pub struct Panel<'a> {
    pub png: Option<&'a [u8]>,
    pub size: (u32, u32),
    pub spots: &'a [Spot],
}

pub const COLORS: [(&str, [u8; 3]); 3] = [
    ("blue", [0, 120, 215]),
    ("orange", [245, 130, 48]),
    ("red", [230, 25, 75]),
];

fn color(kind: Kind) -> [u8; 3] {
    COLORS[match kind {
        Kind::Tap => 0,
        Kind::Dead => 1,
        Kind::Rage => 2,
    }]
    .1
}

const GAP: usize = 12;
const FADE: u32 = 150;

fn blend(canvas: &mut Canvas, x: i64, y: i64, c: [u8; 3], alpha: u32) {
    if x < 0 || y < 0 || x as usize >= canvas.w || y as usize >= canvas.h {
        return;
    }
    let i = (y as usize * canvas.w + x as usize) * 3;
    for (v, c) in canvas.rgb[i..i + 3].iter_mut().zip(c) {
        *v = ((*v as u32 * (255 - alpha) + c as u32 * alpha) / 255) as u8;
    }
}

fn disc(canvas: &mut Canvas, cx: i64, cy: i64, r: i64, c: [u8; 3]) {
    for dy in -r..=r {
        for dx in -r..=r {
            let d2 = dx * dx + dy * dy;
            if d2 <= r * r {
                blend(
                    canvas,
                    cx + dx,
                    cy + dy,
                    c,
                    if d2 >= (r - 2) * (r - 2) { 255 } else { 130 },
                );
            }
        }
    }
}

/// The panels side by side as one PNG. A picture is faded so the spots stand out; a screen with no picture is a grey
/// sheet of its size.
pub fn draw(panels: &[Panel]) -> Result<Vec<u8>, String> {
    let mut sheets: Vec<(Canvas, &Panel)> = Vec::new();
    for p in panels {
        let mut sheet = match p.png {
            Some(png) => decode(png)?,
            None => {
                let (w, h) = (p.size.0.max(1) as usize, p.size.1.max(1) as usize);
                Canvas {
                    w,
                    h,
                    rgb: vec![232; w * h * 3],
                }
            }
        };
        for px in sheet.rgb.iter_mut() {
            *px = ((*px as u32 * (255 - FADE) + 255 * FADE) / 255) as u8;
        }
        sheets.push((sheet, p));
    }
    let width =
        sheets.iter().map(|(s, _)| s.w).sum::<usize>() + GAP * sheets.len().saturating_sub(1);
    let height = sheets.iter().map(|(s, _)| s.h).max().unwrap_or(1);
    let mut out = Canvas {
        w: width.max(1),
        h: height,
        rgb: vec![255; width.max(1) * height * 3],
    };
    let mut left = 0usize;
    for (sheet, p) in &sheets {
        for y in 0..sheet.h {
            let (from, to) = (y * sheet.w * 3, (y * out.w + left) * 3);
            out.rgb[to..to + sheet.w * 3].copy_from_slice(&sheet.rgb[from..from + sheet.w * 3]);
        }
        out.outline(left as i64, 0, sheet.w, sheet.h, [160, 160, 160]);
        let scale = sheet.w as f32 / p.size.0.max(1) as f32;
        for s in p.spots {
            let (cx, cy) = (left as i64 + (s.x * scale) as i64, (s.y * scale) as i64);
            let r = ((12.0 + 3.0 * s.taps.min(8) as f32) * scale.max(0.5)) as i64;
            disc(&mut out, cx, cy, r, color(s.kind));
            if s.taps > 1 {
                out.label_at(cx + r, cy - r, &s.taps.to_string(), color(s.kind), 4);
            }
        }
        left += sheet.w + GAP;
    }
    encode(out.w, out.h, &out.rgb)
}

/// A small grid of brightness, to tell whether two pictures are of one screen: a clock or a cursor differs, a
/// different screen does not stay under [`SAME_SCREEN`].
pub fn signature(png: &[u8]) -> Result<Vec<u8>, String> {
    let c = decode(png)?;
    let (cols, rows) = (16usize, 32usize);
    let mut sig = Vec::with_capacity(cols * rows);
    for r in 0..rows {
        for k in 0..cols {
            let (x0, x1) = (
                k * c.w / cols,
                ((k + 1) * c.w / cols).max(k * c.w / cols + 1),
            );
            let (y0, y1) = (
                r * c.h / rows,
                ((r + 1) * c.h / rows).max(r * c.h / rows + 1),
            );
            let (mut sum, mut n) = (0u32, 0u32);
            for y in y0..y1.min(c.h) {
                for x in x0..x1.min(c.w) {
                    let p = &c.rgb[(y * c.w + x) * 3..][..3];
                    sum += (77 * p[0] as u32 + 150 * p[1] as u32 + 29 * p[2] as u32) >> 8;
                    n += 1;
                }
            }
            sig.push((sum / n.max(1)) as u8);
        }
    }
    Ok(sig)
}

/// The mean difference, out of 255, under which two signatures are one screen.
pub const SAME_SCREEN: u32 = 6;

pub fn same_screen(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len()
        && !a.is_empty()
        && a.iter()
            .zip(b)
            .map(|(x, y)| x.abs_diff(*y) as u32)
            .sum::<u32>()
            / (a.len() as u32)
            < SAME_SCREEN
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(w: u32, h: u32, v: u8) -> Vec<u8> {
        let mut out = Vec::new();
        let mut e = png::Encoder::new(&mut out, w, h);
        e.set_color(png::ColorType::Rgb);
        e.set_depth(png::BitDepth::Eight);
        e.write_header()
            .unwrap()
            .write_image_data(&vec![v; (w * h * 3) as usize])
            .unwrap();
        out
    }

    #[test]
    fn a_spot_is_drawn_in_its_color_on_a_faded_picture() {
        let shot = flat(100, 200, 100);
        let spots = [Spot {
            x: 50.0,
            y: 100.0,
            taps: 4,
            kind: Kind::Dead,
        }];
        let png = draw(&[Panel {
            png: Some(&shot),
            size: (100, 200),
            spots: &spots,
        }])
        .unwrap();
        let c = decode(&png).unwrap();
        assert_eq!((c.w, c.h), (100, 200));
        let at = |x: usize, y: usize| c.rgb[(y * c.w + x) * 3..][..3].to_vec();
        let orange = color(Kind::Dead);
        let middle = at(50, 100);
        assert!(
            middle[0] > middle[2] + 60,
            "{middle:?} is not orange-ish: {orange:?}"
        );
        assert_eq!(at(5, 5), vec![((100u32 * 105 + 255 * 150) / 255) as u8; 3]);
    }

    #[test]
    fn panels_sit_side_by_side_and_a_missing_picture_is_a_grey_sheet() {
        let shot = flat(40, 80, 0);
        let png = draw(&[
            Panel {
                png: Some(&shot),
                size: (40, 80),
                spots: &[],
            },
            Panel {
                png: None,
                size: (30, 60),
                spots: &[],
            },
        ])
        .unwrap();
        let c = decode(&png).unwrap();
        assert_eq!((c.w, c.h), (40 + GAP + 30, 80));
    }

    #[test]
    fn a_clock_change_is_one_screen_and_another_screen_is_not() {
        let a = signature(&flat(60, 120, 120)).unwrap();
        let b = signature(&flat(60, 120, 124)).unwrap();
        let c = signature(&flat(60, 120, 30)).unwrap();
        assert!(same_screen(&a, &b));
        assert!(!same_screen(&a, &c));
    }
}
