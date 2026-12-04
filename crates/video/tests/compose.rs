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
fn a_composed_copy_shows_each_picture_from_the_frame_it_came_in() {
    let dir = tempfile::tempdir().unwrap();
    let (raw, out) = (dir.path().join("raw.mp4"), dir.path().join("out.mp4"));
    movie(
        &raw,
        64,
        128,
        0,
        &[(60, 100_000), (120, 400_000), (180, 500_000)],
    );
    compose(&raw, &out, &spec(60, (64.0, 128.0), Vec::new())).unwrap();
    let (_, shown) = pictures(&out);
    let grey = |n: usize| at(&shown[n], 64, 32, 64)[1];
    let (dark, mid, light) = (grey(0), grey(30 - 1), grey(59));
    assert!(dark + 40 < mid && mid + 40 < light, "{dark} {mid} {light}");
    for (frame, want) in [(5, dark), (6, mid), (29, mid), (30, light)] {
        assert!(
            grey(frame).abs_diff(want) <= 4,
            "frame {frame}: {}",
            grey(frame)
        );
    }
}

#[test]
fn a_copy_keeps_the_time_before_the_first_picture() {
    let dir = tempfile::tempdir().unwrap();
    let (raw, out) = (dir.path().join("raw.mp4"), dir.path().join("out.mp4"));
    movie(&raw, 64, 128, 300_000, &[(90, 500_000)]);
    let done = compose(&raw, &out, &spec(30, (64.0, 128.0), Vec::new())).unwrap();
    assert_eq!(
        (done.recorded.frames, done.recorded.ms),
        (15, 800),
        "{done:?}"
    );
    let t = track(&std::fs::read(&out).unwrap());
    assert_eq!(t.durations, vec![3000; 15]);
}

#[test]
fn a_tap_ripple_paints_where_the_finger_went_grows_and_is_gone_after_350_ms() {
    let dir = tempfile::tempdir().unwrap();
    let (raw, out) = (dir.path().join("raw.mp4"), dir.path().join("out.mp4"));
    movie(&raw, 360, 800, 0, &[(128, 1_000_000)]);
    let tap = Tap {
        at_ms: 200,
        x: 180.0,
        y: 400.0,
    };
    let done = compose(&raw, &out, &spec(60, (360.0, 800.0), vec![tap])).unwrap();
    assert_eq!(done.ripples, 1);
    let (_, shown) = pictures(&out);
    let base = at(&shown[0], 360, 180, 400);
    let moved = |frame: usize, x: usize, y: usize| apart(at(&shown[frame], 360, x, y), base);
    assert!(
        moved(11, 180, 400) <= 6,
        "nothing before the touch: {}",
        moved(11, 180, 400)
    );
    let (first, later, last) = (
        moved(12, 180, 400),
        moved(18, 180, 400),
        moved(30, 180, 400),
    );
    assert!(first > 40, "the dot at the touch: {first}");
    assert!(
        first > later && later > last,
        "it fades: {first} {later} {last}"
    );
    for frame in [34, 45, 59] {
        assert!(moved(frame, 180, 400) <= 6, "gone by 550 ms, frame {frame}");
    }
    assert!(moved(12, 180 + 36, 400) <= 6, "the ring starts small");
    assert!(
        moved(21, 180 + 36, 400) > 25,
        "and grows: {}",
        moved(21, 180 + 36, 400)
    );
    for frame in 0..60 {
        assert!(
            moved(frame, 300, 400) <= 6,
            "far from the touch, frame {frame}"
        );
        assert!(
            moved(frame, 180, 100) <= 6,
            "far from the touch, frame {frame}"
        );
    }
}

#[test]
fn a_tap_in_points_lands_on_the_matching_pixel_of_a_larger_video() {
    let dir = tempfile::tempdir().unwrap();
    let (raw, out) = (dir.path().join("raw.mp4"), dir.path().join("out.mp4"));
    movie(&raw, 720, 1600, 0, &[(128, 200_000)]);
    let tap = Tap {
        at_ms: 0,
        x: 90.0,
        y: 200.0,
    };
    compose(&raw, &out, &spec(60, (360.0, 800.0), vec![tap])).unwrap();
    let (_, shown) = pictures(&out);
    let base = at(&shown[0], 720, 600, 1200);
    assert!(apart(at(&shown[0], 720, 180, 400), base) > 40);
    assert!(apart(at(&shown[0], 720, 90, 200), base) <= 6);
}

#[test]
fn a_tap_after_the_video_ends_draws_nothing_and_is_not_counted() {
    let dir = tempfile::tempdir().unwrap();
    let (raw, out) = (dir.path().join("raw.mp4"), dir.path().join("out.mp4"));
    movie(&raw, 64, 128, 0, &[(128, 200_000)]);
    let tap = Tap {
        at_ms: 5_000,
        x: 32.0,
        y: 64.0,
    };
    let done = compose(&raw, &out, &spec(60, (64.0, 128.0), vec![tap])).unwrap();
    assert_eq!(done.ripples, 0);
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

#[test]
fn a_file_that_is_not_a_video_is_refused_and_nothing_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let (raw, out) = (dir.path().join("raw.mp4"), dir.path().join("out.mp4"));
    std::fs::write(&raw, b"video").unwrap();
    assert!(compose(&raw, &out, &spec(60, (64.0, 128.0), Vec::new())).is_err());
    assert!(!out.exists());
}
