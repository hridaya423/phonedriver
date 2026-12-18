use std::path::Path;

use openh264::encoder::Encoder;
use openh264::formats::YUVSlices;
use phonedriver_video::compose::{Composition, Tap, compose};
use phonedriver_video::h264::{AccessUnit, Decoder};
use phonedriver_video::record::{Recording, probe};

use crate::record::{Track, annex_b, track};

/// An MP4 of flat grey pictures: each `(luma, lasts_us)` is one picture, shown that long, after `lead_us`.
fn movie(path: &Path, w: u32, h: u32, lead_us: u64, pictures: &[(u8, u64)]) {
    let mut rec = Recording::create(path, w, h).unwrap();
    if lead_us > 0 {
        rec.delay_start(lead_us);
    }
    let mut encoder = Encoder::new().unwrap();
    let (wu, hu) = (w as usize, h as usize);
    let chroma = vec![128u8; wu / 2 * hu / 2];
    for (n, &(luma, lasts_us)) in pictures.iter().enumerate() {
        let y = vec![luma; wu * hu];
        if n > 0 {
            encoder.force_intra_frame();
        }
        let planes = YUVSlices::new((&y, &chroma, &chroma), (wu, hu), (wu, wu / 2, wu / 2));
        let data = encoder.encode(&planes).unwrap().to_vec();
        rec.push(
            &AccessUnit {
                pts_us: 0,
                config: false,
                keyframe: true,
                data,
            },
            lasts_us,
        )
        .unwrap();
    }
    rec.finish().unwrap();
}

/// Every picture of an MP4 this crate wrote, as RGB.
fn pictures(path: &Path) -> (Track, Vec<Vec<u8>>) {
    let file = std::fs::read(path).unwrap();
    let t = track(&file);
    let mut decoder = Decoder::new().unwrap();
    let mut config = vec![0, 0, 0, 1];
    config.extend_from_slice(&t.sps);
    config.extend_from_slice(&[0, 0, 0, 1]);
    config.extend_from_slice(&t.pps);
    decoder.decode(&config).unwrap();
    let shown = annex_b(&file, &t)
        .iter()
        .map(|unit| {
            let frame = decoder.decode(unit).unwrap().expect("a picture a sample");
            let png = phonedriver_video::image::encode_png(&frame, 1.0).unwrap();
            phonedriver_video::marks::rgb(&png).unwrap().2
        })
        .collect();
    (t, shown)
}

fn at(rgb: &[u8], width: usize, x: usize, y: usize) -> [u8; 3] {
    let i = (y * width + x) * 3;
    [rgb[i], rgb[i + 1], rgb[i + 2]]
}

fn apart(a: [u8; 3], b: [u8; 3]) -> u8 {
    (0..3).map(|c| a[c].abs_diff(b[c])).max().unwrap()
}

fn spec(fps: u32, screen: (f32, f32), taps: Vec<Tap>) -> Composition {
    Composition { fps, screen, taps }
}

#[test]
fn a_composed_copy_runs_at_60_frames_a_second_with_every_sample_1500_ticks() {
    let dir = tempfile::tempdir().unwrap();
    let (raw, out) = (dir.path().join("raw.mp4"), dir.path().join("out.mp4"));
    movie(
        &raw,
        64,
        128,
        0,
        &[(60, 100_000), (120, 400_000), (180, 500_000)],
    );
    let done = compose(&raw, &out, &spec(60, (64.0, 128.0), Vec::new())).unwrap();
    assert_eq!(
        (done.recorded.frames, done.recorded.ms),
        (60, 1000),
        "{done:?}"
    );
    assert_eq!((done.recorded.width, done.recorded.height), (64, 128));
    assert_eq!(done.pictures, 3);
    assert_eq!(probe(&out).unwrap(), done.recorded);
    let t = track(&std::fs::read(&out).unwrap());
    assert_eq!(
        t.durations,
        vec![1500; 60],
        "90 kHz over 60 frames a second"
    );
    assert_eq!(t.movie_ticks, 90_000);
    assert_eq!(t.sync.first(), Some(&1));
}

#[test]
fn a_simulators_own_recording_is_composed_with_its_colour_description() {
    let raw = Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/simulator_still.mp4"
    ));
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out.mp4");
    let tap = Tap {
        at_ms: 0,
        x: 201.0,
        y: 437.0,
    };
    let done = compose(raw, &out, &spec(60, (402.0, 874.0), vec![tap])).unwrap();
    assert_eq!((done.recorded.width, done.recorded.height), (1206, 2622));
    assert_eq!(
        (
            done.recorded.frames,
            done.recorded.ms,
            done.pictures,
            done.ripples
        ),
        (78, 1300, 1, 1),
        "the movie runs 1306 ms with its one picture held: {done:?}"
    );
    let file = std::fs::read(&out).unwrap();
    assert!(
        file.windows(8)
            .any(|w| w == b"colrnclc" || w == b"colrnclx"),
        "the source's colour box is kept"
    );
    let (_, shown) = pictures(&out);
    assert_eq!(shown.len(), 78);
    let centre = (437 * 3, 201 * 3);
    let held = at(&shown[40], 1206, centre.1, centre.0);
    assert!(apart(at(&shown[0], 1206, centre.1, centre.0), held) > 40);
}

/// A Simulator's recording of a moving screen holds B-frames, which are stored out of the order they are shown in.
/// The fixture's 36 pictures each have a lighter grey than the one shown before it.
#[test]
fn a_recording_with_b_frames_is_shown_in_the_order_the_screen_did() {
    let raw = Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/b_frames.mp4"
    ));
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out.mp4");
    let done = compose(raw, &out, &spec(30, (64.0, 128.0), Vec::new())).unwrap();
    assert_eq!(
        (done.recorded.frames, done.recorded.ms, done.pictures),
        (36, 1200, 36),
        "{done:?}"
    );
    let (_, shown) = pictures(&out);
    let greys: Vec<u8> = shown.iter().map(|rgb| at(rgb, 64, 32, 64)[1]).collect();
    assert!(greys.windows(2).all(|w| w[1] > w[0]), "{greys:?}");
}
