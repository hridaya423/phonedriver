use std::time::Duration;

use phonedriver_video::frame_store::{Frame, FrameStore};
use phonedriver_video::h264::{self, Decoder, WirePacket};
use phonedriver_video::image::encode_png;
use phonedriver_video::stream::VideoStream;

const DENSITY: f32 = 2.625;
const FIXTURE: &[u8] = include_bytes!("fixtures/settings_scroll.h264");

fn flat(w: u32, h: u32, luma: u8) -> Frame {
    let (w, h) = (w as usize, h as usize);
    Frame::from_i420(
        w as u32,
        h as u32,
        vec![luma; w * h],
        vec![128; w * h / 4],
        vec![128; w * h / 4],
    )
}

async fn fixture_frames() -> (h264::CodecHeader, Vec<Frame>) {
    let mut r = FIXTURE;
    let header = h264::read_header(&mut r).await.unwrap();
    let mut decoder = Decoder::new().unwrap();
    let mut frames = Vec::new();
    loop {
        match h264::read_packet(&mut r).await {
            Ok(WirePacket::Access(unit)) => {
                if let Some(f) = decoder.decode(&unit.data).unwrap() {
                    frames.push(f);
                }
            }
            Ok(WirePacket::Reconfigure(_)) => panic!("the fixture never changes size"),
            Ok(WirePacket::Barrier(_)) => panic!("the fixture has no barrier"),
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => panic!("{e}"),
        }
    }
    (header, frames)
}

#[test]
fn a_region_change_reports_its_area_and_box_in_points() {
    let store = FrameStore::new(DENSITY);
    store.publish(flat(1080, 2400, 20));
    let mut y = vec![20u8; 1080 * 2400];
    for row in 600..1200 {
        for col in 100..700 {
            y[row * 1080 + col] = 200;
        }
    }
    let changed = store.publish(Frame::from_i420(
        1080,
        2400,
        y,
        vec![128; 1080 * 2400 / 4],
        vec![128; 1080 * 2400 / 4],
    ));
    let area_pt2 = (600.0 / DENSITY) * (600.0 / DENSITY);
    assert!(
        (changed.changed_area_pt2 - area_pt2).abs() < area_pt2 * 0.1,
        "{} vs {area_pt2}",
        changed.changed_area_pt2
    );
    let b = changed.changed_box.unwrap();
    assert!((b.x - 100.0 / DENSITY).abs() < 4.0 && (b.y - 600.0 / DENSITY).abs() < 4.0);
    assert!((b.w - 600.0 / DENSITY).abs() < 8.0 && (b.h - 600.0 / DENSITY).abs() < 8.0);
}

#[tokio::test]
async fn scrolled_fixture_frames_exceed_the_significant_area_and_the_box_covers_the_list() {
    let (_, frames) = fixture_frames().await;
    let store = FrameStore::new(DENSITY);
    let mut best = None;
    let mut previous = None;
    for f in frames {
        let r = store.publish(f);
        if best.is_none_or(|b: phonedriver_core::device::FrameRef| {
            r.changed_area_pt2 > b.changed_area_pt2
        }) {
            best = Some(r);
        }
        previous = Some(r);
    }
    assert!(previous.is_some());
    let best = best.unwrap();
    assert!(best.changed_area_pt2 > 4096.0, "{best:?}");
    let b = best.changed_box.unwrap();
    let (screen_w, screen_h) = (1080.0 / DENSITY, 2424.0 / DENSITY);
    assert!(b.w > screen_w * 0.5, "{b:?}");
    assert!(b.h > screen_h * 0.3, "{b:?}");
    assert!(b.y > 100.0, "the box starts below the status bar: {b:?}");
    assert!(b.y + b.h < screen_h, "{b:?}");
}

#[test]
fn png_at_scale_one_over_density_has_the_point_size() {
    let frame = flat(1080, 2400, 120);
    let png = encode_png(&frame, 1.0 / DENSITY).unwrap();
    let decoder = png::Decoder::new(std::io::Cursor::new(&png));
    let info = decoder.read_info().unwrap();
    let (w, h) = (info.info().width as i64, info.info().height as i64);
    assert!((w - 412).abs() <= 1 && (h - 915).abs() <= 1, "{w}x{h}");
}

#[tokio::test]
async fn the_pipeline_decodes_every_packet_without_dropping_any() {
    let stream = VideoStream::spawn(FIXTURE, FrameStore::new(DENSITY));
    stream.finished().await;
    assert_eq!(stream.store.latest().unwrap().seq, 59);
    assert_eq!(stream.store.decode_errors(), 0);
    let f = stream.store.latest().unwrap();
    assert_eq!((f.width, f.height), (1080, 2424));
}

#[test]
fn a_downscaled_frame_reports_its_change_in_screen_points() {
    let store = FrameStore::fitted(480.0);
    store.publish(flat(108, 240, 50));
    let (w, h) = (108usize, 240usize);
    let mut y = vec![50u8; w * h];
    for row in 120..240 {
        for col in 54..108 {
            y[row * w + col] = 200;
        }
    }
    let changed = store.publish(Frame::from_i420(
        108,
        240,
        y,
        vec![128; w * h / 4],
        vec![128; w * h / 4],
    ));
    let b = changed.changed_box.expect("a change");
    assert_eq!((b.x, b.y, b.w, b.h), (108.0, 240.0, 108.0, 240.0));
}

fn barrier_packet(id: u64) -> Vec<u8> {
    let mut b = 0u64.to_be_bytes().to_vec();
    b.push(4);
    b.extend_from_slice(&8u32.to_be_bytes());
    b.extend_from_slice(&id.to_be_bytes());
    b
}

#[tokio::test]
async fn a_barrier_passes_only_once_every_packet_before_it_is_decoded_and_shown() {
    use tokio::io::AsyncWriteExt;
    let (mut agent, host) = tokio::io::duplex(1 << 20);
    let stream = VideoStream::spawn(host, FrameStore::new(DENSITY));
    agent.write_all(FIXTURE).await.unwrap();
    let id = stream.next_barrier();
    assert!(!stream.wait_barrier(id, Duration::from_millis(200)).await);
    agent.write_all(&barrier_packet(id)).await.unwrap();
    assert!(stream.wait_barrier(id, Duration::from_secs(60)).await);
    assert_eq!(stream.store.latest().unwrap().seq, 59);
}

#[tokio::test]
async fn a_watcher_that_never_reads_does_not_hold_up_the_stream_and_is_told_it_lagged() {
    use tokio::io::AsyncWriteExt;
    let (mut agent, host) = tokio::io::duplex(1 << 20);
    let stream = VideoStream::spawn(host, FrameStore::new(DENSITY));
    let mut asleep = stream.feed();
    assert!(asleep.start.is_empty());
    agent.write_all(FIXTURE).await.unwrap();
    agent.write_all(&FIXTURE[12..]).await.unwrap();
    drop(agent);
    stream.finished().await;
    assert_eq!(stream.store.latest().unwrap().seq, 118);
    assert!(matches!(
        asleep.next.recv().await,
        Err(tokio::sync::broadcast::error::RecvError::Lagged(_))
    ));
    let late = stream.feed();
    assert!(late.start[0].config, "{:?}", late.start[0].pts_us);
    assert!(late.start[1].keyframe);
    let mut decoder = Decoder::new().unwrap();
    let mut shown = None;
    for unit in &late.start {
        shown = decoder.decode(&unit.data).unwrap().or(shown);
    }
    let png = |f: &Frame| encode_png(f, 1.0).unwrap();
    assert_eq!(png(&shown.unwrap()), png(&stream.store.latest().unwrap()));
}
