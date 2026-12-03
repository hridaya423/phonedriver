//! The picture an Android emulator's camera shows (decision D480). `phonedriver boot` starts an emulator with
//! `-camera-back imagefile:<home>/camera/<serial>.png`; `sensor camera show` rewrites that file, and the emulator reads it
//! the next time an app opens the camera. The frame is the shape the P11b probe proved: a white 4:3 landscape canvas
//! with a 360 px QR code in a box at x=180, y=300, which a scanner decodes whole from the portrait viewfinder. What
//! an app's frame holds was read from a frame the testbed's scanner saved (decision D481): the file turned a quarter
//! to the left and cut to the app's stream, a 16:9 one showing the left 540 px of the canvas.

use std::path::{Path, PathBuf};

pub const WIDTH: u32 = 1280;
pub const HEIGHT: u32 = 960;
const QR_BOX: usize = 360;
const QR_AT: (usize, usize) = (180, 300);
const BAND: usize = 540;
const QUIET: usize = 4;
const MIN_MODULE: usize = 3;
const MAX_PIXELS: u64 = 64_000_000;

/// The file the emulator `serial` reads its camera from.
pub fn feed(home: &Path, serial: &str) -> PathBuf {
    home.join("camera").join(format!("{serial}.png"))
}

/// The file `boot` leaves beside the feed with the guest's `boot_id`: a feed whose emulator has restarted since is
/// not one any more.
pub fn marker(home: &Path, serial: &str) -> PathBuf {
    home.join("camera").join(format!("{serial}.boot"))
}

fn white() -> Vec<u8> {
    vec![255; (WIDTH * HEIGHT * 3) as usize]
}

fn encode(rgb: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, WIDTH, HEIGHT);
    e.set_color(png::ColorType::Rgb);
    e.set_depth(png::BitDepth::Eight);
    e.write_header()
        .and_then(|mut w| w.write_image_data(rgb))
        .expect("a PNG of a fixed size is written to memory");
    out
}

/// The frame with nothing in it: what the camera shows after `sensor camera clear` and before any `sensor camera show`.
pub fn blank() -> Vec<u8> {
    encode(&white())
}

/// The frame that shows `text` as a QR code.
pub fn qr_frame(text: &str) -> Result<Vec<u8>, String> {
    if text.is_empty() {
        return Err(
            "a QR code needs text: `sensor camera show qr:phonedriver://login/ab12`".into(),
        );
    }
    let code = qrcode::QrCode::new(text.as_bytes()).map_err(|e| {
        format!(
            "this text does not fit in a QR code a camera can read ({} bytes): {e}",
            text.len()
        )
    })?;
    let modules = code.width();
    let module = QR_BOX / (modules + 2 * QUIET);
    if module < MIN_MODULE {
        return Err(format!(
            "this text ({} bytes) makes a QR code of {modules} modules, too fine for the camera frame to show readably: use a shorter text, or a link that the app looks up",
            text.len()
        ));
    }
    let side = (modules + 2 * QUIET) * module;
    let at = (
        QR_AT.0 + (QR_BOX - side) / 2 + QUIET * module,
        QR_AT.1 + (QR_BOX - side) / 2 + QUIET * module,
    );
    let mut rgb = white();
    for (i, color) in code.to_colors().into_iter().enumerate() {
        if color != qrcode::Color::Dark {
            continue;
        }
        let (mx, my) = (i % modules, i / modules);
        for dy in 0..module {
            let row = ((at.1 + my * module + dy) * WIDTH as usize + at.0 + mx * module) * 3;
            rgb[row..row + module * 3].fill(0);
        }
    }
    Ok(encode(&rgb))
}

/// The frame that shows `png`, whole and upright, as large as the visible part of the frame lets it be. An app that
/// asks the camera for a 16:9 stream (1280x720) is shown a 540 px wide band at the left of the canvas, from top to
/// bottom, so a picture is fitted inside that band; a 4:3 stream shows the whole canvas.
pub fn image_frame(png: &[u8]) -> Result<Vec<u8>, String> {
    if png.len() < 8 || png[..8] != [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a] {
        let what = if png.starts_with(&[0xff, 0xd8]) {
            "a JPEG"
        } else {
            "not a PNG"
        };
        return Err(format!(
            "the camera takes a PNG and this is {what}: convert it (`sips -s format png in.jpg --out out.png` on a Mac)"
        ));
    }
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder
        .read_info()
        .map_err(|e| format!("this PNG cannot be read: {e}"))?;
    let (w, h) = reader.info().size();
    if u64::from(w) * u64::from(h) > MAX_PIXELS || w == 0 || h == 0 {
        return Err(format!("a picture of {w}x{h} pixels is too large to show"));
    }
    let mut buf = vec![
        0;
        reader
            .output_buffer_size()
            .ok_or("the picture is too large")?
    ];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| format!("this PNG cannot be read: {e}"))?;
    let channels = info.color_type.samples();
    let (w, h) = (w as usize, h as usize);
    let pixel = |x: usize, y: usize| -> [f32; 3] {
        let p = &buf[(y * w + x) * channels..][..channels];
        let (rgb, alpha) = match channels {
            1 => ([p[0]; 3], 255),
            2 => ([p[0]; 3], p[1]),
            3 => ([p[0], p[1], p[2]], 255),
            _ => ([p[0], p[1], p[2]], p[3]),
        };
        let a = f32::from(alpha) / 255.0;
        rgb.map(|c| f32::from(c) * a + 255.0 * (1.0 - a))
    };
    let scale = (BAND as f32 / w as f32).min(HEIGHT as f32 / h as f32);
    let (fit_w, fit_h) = (
        ((w as f32 * scale).round() as usize).clamp(1, BAND),
        ((h as f32 * scale).round() as usize).clamp(1, HEIGHT as usize),
    );
    let (left, top) = ((BAND - fit_w) / 2, (HEIGHT as usize - fit_h) / 2);
    let mut rgb = white();
    for dy in 0..fit_h {
        let sy = (dy as f32 / scale) as usize..(((dy + 1) as f32 / scale).ceil() as usize).max(1);
        for dx in 0..fit_w {
            let sx =
                (dx as f32 / scale) as usize..(((dx + 1) as f32 / scale).ceil() as usize).max(1);
            let (mut sum, mut n) = ([0.0f32; 3], 0.0f32);
            for y in sy.start..sy.end.min(h).max(sy.start + 1) {
                for x in sx.start..sx.end.min(w).max(sx.start + 1) {
                    let at = pixel(x.min(w - 1), y.min(h - 1));
                    sum.iter_mut().zip(at).for_each(|(s, c)| *s += c);
                    n += 1.0;
                }
            }
            let out = ((top + dy) * WIDTH as usize + left + dx) * 3;
            for c in 0..3 {
                rgb[out + c] = (sum[c] / n).round() as u8;
            }
        }
    }
    Ok(encode(&rgb))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(png: &[u8]) -> (usize, usize, Vec<u8>) {
        let mut reader = png::Decoder::new(std::io::Cursor::new(png))
            .read_info()
            .unwrap();
        let mut buf = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).unwrap();
        (info.width as usize, info.height as usize, buf)
    }

    fn source(
        w: u32,
        h: u32,
        color: png::ColorType,
        paint: impl Fn(u32, u32) -> Vec<u8>,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        let mut e = png::Encoder::new(&mut out, w, h);
        e.set_color(color);
        e.set_depth(png::BitDepth::Eight);
        let paint = &paint;
        let data: Vec<u8> = (0..h)
            .flat_map(|y| (0..w).flat_map(move |x| paint(x, y)))
            .collect();
        e.write_header().unwrap().write_image_data(&data).unwrap();
        out
    }

    fn px(buf: &[u8], x: usize, y: usize) -> [u8; 3] {
        let at = (y * WIDTH as usize + x) * 3;
        [buf[at], buf[at + 1], buf[at + 2]]
    }

    #[test]
    fn a_qr_frame_is_a_4_by_3_canvas_with_the_code_only_inside_its_box() {
        let (w, h, rgb) = decode(&qr_frame("phonedriver://login/ab12").unwrap());
        assert_eq!((w, h), (1280, 960));
        let mut dark = 0;
        for y in 0..h {
            for x in 0..w {
                if px(&rgb, x, y) == [0, 0, 0] {
                    dark += 1;
                    assert!(
                        (QR_AT.0..QR_AT.0 + QR_BOX).contains(&x)
                            && (QR_AT.1..QR_AT.1 + QR_BOX).contains(&y),
                        "dark pixel outside the box at {x},{y}"
                    );
                }
            }
        }
        assert!(dark > 4000, "{dark} dark pixels");
        assert_eq!(px(&rgb, QR_AT.0 + 1, QR_AT.1 + 1), [255, 255, 255]);
    }

    #[test]
    fn a_qr_module_is_at_least_three_pixels_and_a_text_too_long_to_scan_is_refused() {
        let long = "x".repeat(900);
        let said = qr_frame(&long).unwrap_err();
        assert!(
            said.contains("900 bytes") && said.contains("shorter text"),
            "{said}"
        );
        assert!(qr_frame("").unwrap_err().contains("needs text"));
        assert!(qr_frame(&"y".repeat(150)).is_ok());
    }

    #[test]
    fn a_portrait_picture_is_fitted_upright_inside_the_left_band_every_stream_shows() {
        let shot = source(100, 200, png::ColorType::Rgb, |x, y| {
            if x < 20 && y < 20 {
                vec![255, 0, 0]
            } else {
                vec![0, 0, 255]
            }
        });
        let (w, h, rgb) = decode(&image_frame(&shot).unwrap());
        assert_eq!((w, h), (1280, 960));
        assert_eq!(
            px(&rgb, 35, 5),
            [255, 0, 0],
            "the top left of the picture is at the top of the band"
        );
        assert_eq!(px(&rgb, 270, 480), [0, 0, 255]);
        assert_eq!(
            px(&rgb, 700, 480),
            [255, 255, 255],
            "nothing outside the band"
        );
        assert_eq!(px(&rgb, 5, 5), [255, 255, 255]);
        let wide = source(400, 100, png::ColorType::Rgb, |x, _| {
            if x >= 360 {
                vec![255, 0, 0]
            } else {
                vec![0, 0, 255]
            }
        });
        let (_, _, rgb) = decode(&image_frame(&wide).unwrap());
        assert_eq!(px(&rgb, 270, 480), [0, 0, 255]);
        assert_eq!(
            px(&rgb, 520, 480),
            [255, 0, 0],
            "the right edge of a wide picture is inside the band"
        );
        assert_eq!(
            px(&rgb, 270, 380),
            [255, 255, 255],
            "a wide picture is scaled to the band's width and leaves white above and below"
        );
    }

    #[test]
    fn grey_and_see_through_pictures_are_read_and_a_jpeg_or_text_is_refused_with_what_to_do() {
        let grey = source(8, 8, png::ColorType::Grayscale, |_, _| vec![0]);
        let (_, _, rgb) = decode(&image_frame(&grey).unwrap());
        assert_eq!(px(&rgb, 270, 480), [0, 0, 0]);
        let clear = source(8, 8, png::ColorType::Rgba, |_, _| vec![0, 0, 0, 0]);
        let (_, _, rgb) = decode(&image_frame(&clear).unwrap());
        assert_eq!(px(&rgb, 270, 480), [255, 255, 255]);
        let said = image_frame(&[0xff, 0xd8, 0xff, 0xe0, 0, 0, 0, 0, 0]).unwrap_err();
        assert!(said.contains("a JPEG") && said.contains("sips"), "{said}");
        assert!(image_frame(b"hello").unwrap_err().contains("not a PNG"));
    }

    #[test]
    fn the_feed_and_its_boot_marker_are_beside_each_other_under_the_home() {
        let home = Path::new("/h");
        assert_eq!(
            feed(home, "emulator-5554"),
            Path::new("/h/camera/emulator-5554.png")
        );
        assert_eq!(
            marker(home, "emulator-5554"),
            Path::new("/h/camera/emulator-5554.boot")
        );
    }
}
