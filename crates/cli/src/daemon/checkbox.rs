//! Whether a web checkbox or radio button is ticked, read from the screenshot.
//!
//! Chromium's accessibility node for a web page's checkbox or radio button says neither checkable nor checked (checked,
//! checkable, `getChecked`, state description and extras all stay empty on API 37, before and after it is toggled), so
//! the tree cannot tell a ticked one from an empty one. A ticked box is drawn filled with the page's accent color, a
//! ticked radio has a dot of it, an empty one has neither.

use phonedriver_core::error::{Error, Op};
use phonedriver_core::geometry::Rect;

const INSET: f32 = 0.2;
const COLORED_SHARE: f32 = 0.2;
const COLORED_SPREAD: i32 = 60;

fn unreadable() -> Error {
    Error::Unsupported {
        op: Op::Screenshot,
        reason: "the screenshot could not be read to tell whether a checkbox is ticked",
    }
}

/// A box can be read from the screenshot only when all of it is drawn there: Chrome zoomed in on a focused field
/// reports the checkboxes past the left edge, and their pixels were read from whatever the edge showed.
pub fn readable(b: Rect, screen: Rect, keyboard: Option<Rect>) -> bool {
    let bottom = keyboard.map_or(screen.y + screen.h, |k| k.y);
    b.x >= screen.x && b.y >= screen.y && b.x + b.w <= screen.x + screen.w && b.y + b.h <= bottom
}

/// For each box in pixels, whether most of its inside is a saturated color. `png` is a screenshot at one pixel per point.
pub fn ticked(png: &[u8], boxes: &[Rect]) -> Result<Vec<bool>, Error> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(png))
        .read_info()
        .map_err(|_| unreadable())?;
    let mut buf = vec![0; reader.output_buffer_size().ok_or_else(unreadable)?];
    let info = reader.next_frame(&mut buf).map_err(|_| unreadable())?;
    let channels = match (info.color_type, info.bit_depth) {
        (png::ColorType::Rgb, png::BitDepth::Eight) => 3,
        (png::ColorType::Rgba, png::BitDepth::Eight) => 4,
        _ => return Err(unreadable()),
    };
    let (w, h) = (info.width as usize, info.height as usize);
    Ok(boxes
        .iter()
        .map(|b| {
            let (dx, dy) = (b.w * INSET, b.h * INSET);
            let x0 = (b.x + dx).round().max(0.0) as usize;
            let y0 = (b.y + dy).round().max(0.0) as usize;
            let x1 = ((b.x + b.w - dx).round().max(0.0) as usize).min(w);
            let y1 = ((b.y + b.h - dy).round().max(0.0) as usize).min(h);
            let (mut colored, mut all) = (0usize, 0usize);
            for y in y0..y1 {
                for x in x0..x1 {
                    let p = &buf[(y * w + x) * channels..];
                    let spread =
                        i32::from(p[0].max(p[1]).max(p[2])) - i32::from(p[0].min(p[1]).min(p[2]));
                    colored += usize::from(spread > COLORED_SPREAD);
                    all += 1;
                }
            }
            all > 0 && colored as f32 / all as f32 >= COLORED_SHARE
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(draw: impl Fn(usize, usize) -> [u8; 3]) -> Vec<u8> {
        let (w, h) = (80usize, 40usize);
        let mut rgb = Vec::new();
        for y in 0..h {
            for x in 0..w {
                rgb.extend(draw(x, y));
            }
        }
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, w as u32, h as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()
            .and_then(|mut wr| wr.write_image_data(&rgb))
            .unwrap();
        out
    }

    fn at(x: usize, y: usize, left: usize) -> bool {
        (left..left + 17).contains(&x) && (10..27).contains(&y)
    }

    fn edge(x: usize, y: usize, left: usize) -> bool {
        at(x, y, left) && (x == left || x == left + 16 || y == 10 || y == 26)
    }

    const BLUE: [u8; 3] = [0, 117, 255];
    const WHITE: [u8; 3] = [255, 255, 255];
    const GRAY: [u8; 3] = [118, 118, 118];

    fn box_at(left: f32) -> Rect {
        Rect {
            x: left,
            y: 10.0,
            w: 17.0,
            h: 17.0,
        }
    }

    #[test]
    fn a_box_filled_with_the_accent_color_is_ticked_and_an_empty_one_is_not() {
        let png = screen(|x, y| {
            if at(x, y, 5) && (9..18).contains(&x) && (14..23).contains(&y) {
                WHITE
            } else if at(x, y, 5) && !edge(x, y, 5) {
                BLUE
            } else if edge(x, y, 5) || edge(x, y, 40) {
                GRAY
            } else {
                WHITE
            }
        });
        assert_eq!(
            ticked(&png, &[box_at(5.0), box_at(40.0)]).unwrap(),
            [true, false]
        );
    }
}
