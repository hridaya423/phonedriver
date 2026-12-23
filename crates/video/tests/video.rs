use std::time::Duration;

use phonedriver_video::frame_store::{Frame, FrameStore};
use phonedriver_video::h264::Decoder;
use phonedriver_video::image::encode_png;
use phonedriver_video::stream::VideoStream;

const DENSITY: f32 = 2.625;
const FIXTURE: &[u8] = include_bytes!("fixtures/settings_scroll.h264");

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
    assert_eq!(stream.store.decode_errors(), 0);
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
