//! The capture of an iPad's display stream the decoder tests share.

use crate::frame_store::Frame;
use crate::rtp::{Depacketizer, Event};

const CAPTURE: &[u8] = include_bytes!("../tests/fixtures/ipad_testbed_h264.rtp");

pub(crate) fn units() -> Vec<Vec<u8>> {
    let mut depacketizer = Depacketizer::new();
    let mut rest = CAPTURE;
    let mut units = Vec::new();
    while rest.len() >= 4 {
        let n = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
        for event in depacketizer.push(&rest[4..4 + n]) {
            if let Event::Unit(unit) = event {
                units.push(unit.data);
            }
        }
        rest = &rest[4 + n..];
    }
    units
}

/// FNV-1a over the 64-bit little-endian words of every plane of the 95 pictures ffmpeg 8 decodes from the capture.
const FFMPEG_PICTURES: u64 = 0x2428_cc61_db65_05e3;

/// Decodes the capture with `decode` and holds its pictures against ffmpeg's.
pub(crate) fn gives_ffmpegs_pictures(mut decode: impl FnMut(&[u8]) -> Option<Frame>) {
    let (mut hash, mut planes, mut pictures) = (0xcbf2_9ce4_8422_2325_u64, Vec::new(), 0);
    for unit in units() {
        if let Some(frame) = decode(&unit) {
            pictures += 1;
            planes.extend_from_slice(&frame.y);
            planes.extend_from_slice(&frame.u);
            planes.extend_from_slice(&frame.v);
            let whole = planes.len() - planes.len() % 8;
            for &word in planes[..whole].as_chunks::<8>().0 {
                hash = (hash ^ u64::from_le_bytes(word)).wrapping_mul(0x100_0000_01b3);
            }
            planes.drain(..whole);
        }
    }
    assert_eq!(pictures, 95);
    assert_eq!(hash, FFMPEG_PICTURES);
}
