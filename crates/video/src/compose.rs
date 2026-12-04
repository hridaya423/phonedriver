//! A copy of a recording at a constant frame rate, with a ripple where each touch went (D1126). Each frame of the
//! copy shows the picture the recording showed at that moment; the copy is encoded again with openh264.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use openh264::OpenH264API;
use openh264::encoder::{
    Complexity, Encoder, EncoderConfig, FrameRate, FrameType, IntraFramePeriod, RateControlMode,
    VuiConfig,
};
use openh264::formats::YUVSlices;

use crate::frame_store::Frame;
use crate::h264::{AccessUnit, DisplayStream};
use crate::record::{Recorded, Recording, be32, child, movie_box};

const SLICE_BYTES: u32 = 60_000;

/// The fastest copy that can be asked for.
pub const MAX_FPS: u32 = 60;
/// How long a ripple stays after its touch.
pub const RIPPLE_US: u64 = 350_000;

/// A touch at `at_ms` on the video's clock, at `x`,`y` in screen points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tap {
    pub at_ms: u64,
    pub x: f32,
    pub y: f32,
}

/// How a copy is made. `screen` is the screen's size in points, which places each tap on the video's pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct Composition {
    pub fps: u32,
    pub screen: (f32, f32),
    pub taps: Vec<Tap>,
}

/// The copy, how many pictures of the recording it holds, and how many taps it drew.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Composed {
    pub recorded: Recorded,
    pub pictures: u32,
    pub ripples: u32,
}

/// Writes `output` as a copy of the MP4 at `input`, which may be the same path. `output` is replaced only when the
/// whole copy was made.
pub fn compose(input: &Path, output: &Path, spec: &Composition) -> io::Result<Composed> {
    let mut part = output.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    let made = copy(input, &part, spec).and_then(|done| {
        std::fs::rename(&part, output)?;
        Ok(done)
    });
    if made.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    made.map(|mut done| {
        done.recorded.path = output.to_path_buf();
        done
    })
}

fn other(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

fn copy(input: &Path, output: &Path, spec: &Composition) -> io::Result<Composed> {
    if !(1..=MAX_FPS).contains(&spec.fps) {
        return Err(other(format!(
            "a copy runs at 1 to {MAX_FPS} frames a second"
        )));
    }
    let mut file = File::open(input)?;
    let movie = read(&mut file)?;
    let (width, height) = (movie.width & !1, movie.height & !1);
    let fps = u64::from(spec.fps);
    let mut pictures = Pictures::new(file, &movie)?;
    let start = pictures.times[0];
    let count = ((movie.end_us.saturating_sub(start) * fps + 500_000) / 1_000_000).max(1);
    let unit = width.max(height) as f32 / spec.screen.0.max(spec.screen.1).max(1.0);

    // openh264 runs threads only across slices, so the picture is cut into slices of this many bytes at most.
    let config = EncoderConfig::new()
        .max_frame_rate(FrameRate::from_hz(spec.fps as f32))
        .rate_control_mode(RateControlMode::Off)
        .complexity(Complexity::Low)
        .num_threads(0)
        .max_slice_len(SLICE_BYTES)
        .intra_frame_period(IntraFramePeriod::from_num_frames(spec.fps * 2))
        .vui(VuiConfig::bt709());
    let mut encoder =
        Encoder::with_api_config(OpenH264API::from_source(), config).map_err(other)?;
    let mut rec = Recording::create(output, width, height)?;
    if let Some(colour) = &movie.colour {
        rec.describe_colour(colour.clone());
    }
    if start > 0 {
        rec.delay_start(start);
    }

    let mut held: Option<Frame> = None;
    let mut canvas: Option<Frame> = None;
    let mut coming = pictures.next()?;
    let mut given = 0;
    let mut drawn = vec![false; spec.taps.len()];
    let ticks = |frame: u64| ((frame * 90_000 + fps / 2) / fps) as u32;
    for k in 0..count {
        let now = start + k * 1_000_000 / fps;
        let middle = start + (2 * k + 1) * 500_000 / fps;
        let mut fresh = false;
        while coming
            .as_ref()
            .is_some_and(|(at, _)| held.is_none() || *at <= middle)
        {
            if let Some((_, frame)) = coming.take() {
                if frame.width < width || frame.height < height {
                    return Err(other("the recording changes size"));
                }
                if let Some(old) = held.replace(frame.cropped(width, height)) {
                    pictures.decoder.recycle(old);
                }
                fresh = true;
            }
            coming = pictures.next()?;
        }
        let Some(frame) = &held else {
            return Err(other("no picture of the recording could be decoded"));
        };
        given += u32::from(fresh);
        let mut painted = false;
        for (i, tap) in spec.taps.iter().enumerate() {
            let since = match now.checked_sub(tap.at_ms * 1000) {
                Some(since) if since < RIPPLE_US => since,
                _ => continue,
            };
            let on = match canvas.take() {
                Some(mut on) if !painted => {
                    on.copy_from(frame);
                    canvas.insert(on)
                }
                Some(on) => canvas.insert(on),
                None => canvas.insert(frame.clone()),
            };
            painted = true;
            ripple(
                on,
                (tap.x * unit, tap.y * unit),
                unit,
                since as f32 / RIPPLE_US as f32,
            );
            drawn[i] = true;
        }
        let shown = match &canvas {
            Some(on) if painted => on,
            _ => frame,
        };
        let (w, h) = (width as usize, height as usize);
        let planes = YUVSlices::new((&shown.y, &shown.u, &shown.v), (w, h), (w, w / 2, w / 2));
        let encoded = encoder.encode(&planes).map_err(other)?;
        let keyframe = encoded.frame_type() == FrameType::IDR;
        rec.push_ticks(
            &AccessUnit {
                pts_us: now,
                config: false,
                keyframe,
                data: encoded.to_vec(),
            },
            ticks(k + 1) - ticks(k),
        )?;
    }
    Ok(Composed {
        recorded: rec.finish()?,
        pictures: given,
        ripples: drawn.iter().filter(|d| **d).count() as u32,
    })
}

/// BT.709 limited range, as `Y, Cb, Cr`.
const BLUE: [f32; 3] = [93.0, 192.0, 102.0];
const WHITE: [f32; 3] = [235.0, 128.0, 128.0];

/// Draws one moment of a ripple, `progress` from 0 (the touch) towards 1 (gone): a dot where the finger went and a
/// ring that grows away from it, both fading. `unit` is the picture's pixels in a screen point.
pub fn ripple(frame: &mut Frame, centre: (f32, f32), unit: f32, progress: f32) {
    let fade = (1.0 - progress).clamp(0.0, 1.0);
    let eased = 1.0 - fade.powi(3);
    let dot = 11.0 * unit;
    let ring = (12.0 + 30.0 * eased) * unit;
    let (band, edge) = (2.0 * unit, 0.8 * unit);
    let reach = ring + band + 2.0 * edge + 1.0;
    let layers = |distance: f32| {
        let cover = |inside: f32| (inside + 0.5).clamp(0.0, 1.0);
        [
            (0.6 * fade * cover(dot - distance), BLUE),
            (0.9 * fade * cover(band - (distance - ring).abs()), BLUE),
            (
                0.9 * fade * cover(edge - (distance - ring - band - edge).abs()),
                WHITE,
            ),
        ]
    };
    let (width, height) = (frame.width as usize, frame.height as usize);
    let chroma_width = width.div_ceil(2);
    let span = |c: f32, step: f32, len: usize| {
        let from = ((c - reach) / step).floor().max(0.0) as usize;
        let to = (((c + reach) / step).ceil().max(0.0) as usize).min(len);
        from..to
    };
    for (step, planes) in [(1.0, 0..1), (2.0, 1..3)] {
        let stride = if step == 1.0 { width } else { chroma_width };
        let rows = if step == 1.0 {
            height
        } else {
            height.div_ceil(2)
        };
        for row in span(centre.1, step, rows) {
            for col in span(centre.0, step, stride) {
                let dx = (col as f32 + 0.5) * step - centre.0;
                let dy = (row as f32 + 0.5) * step - centre.1;
                let layers = layers(dx.hypot(dy));
                if layers.iter().all(|(alpha, _)| *alpha == 0.0) {
                    continue;
                }
                for plane in planes.clone() {
                    let pixel = match plane {
                        0 => &mut frame.y[row * stride + col],
                        1 => &mut frame.u[row * stride + col],
                        _ => &mut frame.v[row * stride + col],
                    };
                    let mut value = f32::from(*pixel);
                    for (alpha, colour) in layers {
                        value += (colour[plane] - value) * alpha;
                    }
                    *pixel = value.round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
}

/// The recording's pictures in the order they were shown, each with when. A file with B-frames, as a Simulator's
/// of a moving screen is, stores them in another order. [`DisplayStream`] has openh264 give each picture for its own
/// sample (its own reordering showed neighbouring pictures of such a file the wrong way round), and a picture is
/// kept here until the container's times say it is next.
struct Pictures<'a> {
    file: File,
    movie: &'a Movie,
    times: Vec<u64>,
    decoder: DisplayStream,
    decoded: Vec<(u64, Frame)>,
    read: usize,
    given: usize,
}

impl<'a> Pictures<'a> {
    fn new(file: File, movie: &'a Movie) -> io::Result<Pictures<'a>> {
        let mut times: Vec<u64> = movie.samples.iter().map(|s| s.at_us).collect();
        times.sort_unstable();
        let mut decoder = DisplayStream::new().map_err(other)?;
        decoder.decode(&movie.parameters).map_err(other)?;
        Ok(Pictures {
            file,
            movie,
            times,
            decoder,
            decoded: Vec::new(),
            read: 0,
            given: 0,
        })
    }

    fn next(&mut self) -> io::Result<Option<(u64, Frame)>> {
        const MAX_REORDER: usize = 16;
        while let Some(&due) = self.times.get(self.given) {
            if let Some(i) = self.decoded.iter().position(|(at, _)| *at == due) {
                self.given += 1;
                return Ok(Some(self.decoded.swap_remove(i)));
            }
            if self.decoded.len() >= MAX_REORDER {
                self.given += 1;
                continue;
            }
            let Some(sample) = self.movie.samples.get(self.read) else {
                self.given += 1;
                continue;
            };
            self.read += 1;
            let unit = annex_b(&mut self.file, sample, self.movie.length_size)?;
            if let Some(frame) = self.decoder.decode(&unit).map_err(other)? {
                self.decoded.push((sample.at_us, frame));
            }
        }
        Ok(None)
    }
}

struct Sample {
    offset: u64,
    size: u32,
    /// When the sample is shown, on the movie's clock.
    at_us: u64,
}

struct Movie {
    width: u32,
    height: u32,
    /// The bytes of the length before each NAL unit of a sample.
    length_size: usize,
    /// The parameter sets, in Annex B.
    parameters: Vec<u8>,
    colour: Option<Vec<u8>>,
    samples: Vec<Sample>,
    end_us: u64,
}

fn microseconds(ticks: u64, timescale: u64) -> Option<u64> {
    u64::try_from(u128::from(ticks) * 1_000_000 / u128::from(timescale.max(1))).ok()
}

fn be64(bytes: &[u8], at: usize) -> Option<u64> {
    Some(be32(bytes, at)? << 32 | be32(bytes, at + 4)?)
}

/// The first video track of an MP4 or QuickTime file: this crate's own recordings and a Simulator's.
fn read(file: &mut File) -> io::Result<Movie> {
    let moov = movie_box(file)?;
    parse(&moov)
        .filter(|m| !m.samples.is_empty() && m.width >= 2 && m.height >= 2)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "the file holds no H.264 video this reader understands",
            )
        })
}

fn parse(moov: &[u8]) -> Option<Movie> {
    let mvhd = child(moov, b"mvhd")?;
    let (movie_scale, movie_ticks) = match mvhd.first()? {
        0 => (be32(mvhd, 12)?, be32(mvhd, 16)?),
        _ => (be32(mvhd, 20)?, be64(mvhd, 24)?),
    };
    let mut boxes = moov;
    let (trak, tkhd) = loop {
        let size = be32(boxes, 0)? as usize;
        let (name, body) = (boxes.get(4..8)?, boxes.get(8..size)?);
        boxes = &boxes[size..];
        if name == b"trak"
            && let Some(tkhd) = child(body, b"tkhd")
            && be32(tkhd, tkhd.len().checked_sub(8)?)? >> 16 > 0
        {
            break (body, tkhd);
        }
    };
    let width = (be32(tkhd, tkhd.len().checked_sub(8)?)? >> 16) as u32;
    let height = (be32(tkhd, tkhd.len() - 4)? >> 16) as u32;
    let mdia = child(trak, b"mdia")?;
    let mdhd = child(mdia, b"mdhd")?;
    let media_scale = match mdhd.first()? {
        0 => be32(mdhd, 12)?,
        _ => be32(mdhd, 20)?,
    };

    let (mut lead, mut skipped) = (0, 0);
    if let Some(elst) = child(trak, b"edts").and_then(|e| child(e, b"elst")) {
        let wide = *elst.first()? == 1;
        for i in 0..be32(elst, 4)? as usize {
            let (length, from) = if wide {
                let at = 8 + 20 * i;
                (be64(elst, at)?, be64(elst, at + 8)? as i64)
            } else {
                let at = 8 + 12 * i;
                (
                    be32(elst, at)?,
                    i64::from(be32(elst, at + 4)? as u32 as i32),
                )
            };
            if from < 0 {
                lead += length;
            } else {
                skipped = from as u64;
                break;
            }
        }
    }
    let lead_us = microseconds(lead, movie_scale)?;

    let stbl = child(child(mdia, b"minf")?, b"stbl")?;
    let entry = child(child(stbl, b"stsd")?.get(8..)?, b"avc1")?.get(78..)?;
    let avcc = child(entry, b"avcC")?;
    let length_size = usize::from(avcc.get(4)? & 3) + 1;
    let mut parameters = Vec::new();
    let mut at = 5;
    for mask in [0x1f, 0xff] {
        let sets = avcc.get(at)? & mask;
        at += 1;
        for _ in 0..sets {
            let len = usize::from(u16::from_be_bytes([*avcc.get(at)?, *avcc.get(at + 1)?]));
            parameters.extend_from_slice(&[0, 0, 0, 1]);
            parameters.extend_from_slice(avcc.get(at + 2..at + 2 + len)?);
            at += 2 + len;
        }
    }
    let colour = child(entry, b"colr").map(<[u8]>::to_vec);

    const MAX_SAMPLES: usize = 1_000_000;
    let stsz = child(stbl, b"stsz")?;
    let (each, count) = (be32(stsz, 4)?, be32(stsz, 8)? as usize);
    if count > MAX_SAMPLES {
        return None;
    }
    let mut sizes = Vec::new();
    for i in 0..count {
        sizes.push(match each {
            0 => be32(stsz, 12 + 4 * i)? as u32,
            n => n as u32,
        });
    }
    let (offsets, wide) = match child(stbl, b"stco") {
        Some(stco) => (stco, false),
        None => (child(stbl, b"co64")?, true),
    };
    let stsc = child(stbl, b"stsc")?;
    let runs = (0..be32(stsc, 4)? as usize)
        .map(|i| Some((be32(stsc, 8 + 12 * i)?, be32(stsc, 12 + 12 * i)?)))
        .collect::<Option<Vec<_>>>()?;
    let mut places = Vec::new();
    for chunk in 0..be32(offsets, 4)? as usize {
        let mut offset = match wide {
            true => be64(offsets, 8 + 8 * chunk)?,
            false => be32(offsets, 8 + 4 * chunk)?,
        };
        let holds = runs.iter().rev().find(|r| r.0 <= chunk as u64 + 1)?.1;
        for _ in 0..holds {
            let Some(&size) = sizes.get(places.len()) else {
                break;
            };
            places.push((offset, size));
            offset += u64::from(size);
        }
    }

    let table = |name: &[u8; 4]| -> Option<Vec<u64>> {
        let Some(body) = child(stbl, name) else {
            return Some(Vec::new());
        };
        let mut out = Vec::new();
        for i in 0..be32(body, 4)? as usize {
            let (run, value) = (be32(body, 8 + 8 * i)?, be32(body, 12 + 8 * i)?);
            let room = (count - out.len().min(count)) as u64;
            out.extend(std::iter::repeat_n(value, run.min(room) as usize));
        }
        Some(out)
    };
    let (durations, shifts) = (table(b"stts")?, table(b"ctts")?);
    let mut decoded = 0u64;
    let mut samples = Vec::new();
    for (i, (offset, size)) in places.into_iter().enumerate() {
        let shift = shifts.get(i).map_or(0, |s| i64::from(*s as u32 as i32));
        let shown = decoded.saturating_add_signed(shift).saturating_sub(skipped);
        samples.push(Sample {
            offset,
            size,
            at_us: lead_us + microseconds(shown, media_scale)?,
        });
        decoded += *durations.get(i)?;
    }
    Some(Movie {
        width,
        height,
        length_size,
        parameters,
        colour,
        samples,
        end_us: microseconds(movie_ticks, movie_scale)?,
    })
}

/// A sample as the decoder takes it: each NAL unit after a start code.
fn annex_b(file: &mut File, sample: &Sample, length_size: usize) -> io::Result<Vec<u8>> {
    let mut bytes = vec![0; sample.size as usize];
    file.seek(SeekFrom::Start(sample.offset))?;
    file.read_exact(&mut bytes)?;
    let mut out = Vec::with_capacity(bytes.len() + 16);
    let mut rest = &bytes[..];
    while rest.len() > length_size {
        let (length, body) = rest.split_at(length_size);
        let length = length.iter().fold(0, |n, b| n << 8 | usize::from(*b));
        let Some((nal, after)) = body.split_at_checked(length) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "a sample of the recording is cut short",
            ));
        };
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(nal);
        rest = after;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grey(w: u32, h: u32) -> Frame {
        let chroma = (w.div_ceil(2) * h.div_ceil(2)) as usize;
        Frame::from_i420(
            w,
            h,
            vec![128; (w * h) as usize],
            vec![128; chroma],
            vec![128; chroma],
        )
    }

    #[test]
    fn a_ripples_ring_grows_and_fades_and_nothing_past_its_reach_is_touched() {
        let mut seen = Vec::new();
        for step in 0..8 {
            let mut frame = grey(200, 200);
            ripple(&mut frame, (100.0, 100.0), 1.0, step as f32 / 8.0);
            let row = &frame.y[100 * 200..101 * 200];
            let outermost = (100..200).rev().find(|&x| row[x] != 128).unwrap();
            seen.push((outermost, row[100].abs_diff(128)));
            let reach = 100 + 48;
            assert!(row[reach..].iter().all(|&y| y == 128), "step {step}");
            assert_eq!(frame.y[0], 128);
        }
        assert!(
            seen.windows(2).all(|w| w[0].0 <= w[1].0 && w[0].1 > w[1].1),
            "{seen:?}"
        );
        assert!(seen[7].0 >= seen[0].0 + 20, "{seen:?}");
        let mut gone = grey(200, 200);
        ripple(&mut gone, (100.0, 100.0), 1.0, 1.0);
        assert!(
            gone.y
                .iter()
                .chain(&gone.u)
                .chain(&gone.v)
                .all(|&v| v == 128)
        );
    }

    #[test]
    fn a_ripple_over_the_edge_of_an_odd_picture_is_cut_to_it() {
        for centre in [(0.0, 0.0), (33.0, 17.0), (-500.0, 4.0), (900.0, 900.0)] {
            let mut frame = grey(33, 17);
            ripple(&mut frame, centre, 3.0, 0.5);
        }
    }
}
