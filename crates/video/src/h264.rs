//! The agent's video wire format (protocol section 2) and the H.264 decoder.

use std::io;

use openh264::formats::YUVSource;
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::frame_store::Frame;

const FOURCC_H264: &[u8; 4] = b"h264";
const MAX_PACKET: usize = 64 << 20;
const FLAG_BARRIER: u8 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodecHeader {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessUnit {
    pub pts_us: u64,
    pub config: bool,
    pub keyframe: bool,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WirePacket {
    Access(AccessUnit),
    /// The display changed size or rotation; a new config packet and keyframe follow.
    Reconfigure(CodecHeader),
    /// Written by the agent between packets when the host asks (`video_barrier`): every packet before it is already read.
    Barrier(u64),
}

pub async fn read_header<R: AsyncRead + Unpin>(r: &mut R) -> io::Result<CodecHeader> {
    let mut h = [0u8; 12];
    r.read_exact(&mut h).await?;
    if &h[..4] != FOURCC_H264 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unsupported codec {:?}", &h[..4]),
        ));
    }
    Ok(CodecHeader {
        width: u32::from_be_bytes([h[4], h[5], h[6], h[7]]),
        height: u32::from_be_bytes([h[8], h[9], h[10], h[11]]),
    })
}

pub async fn read_packet<R: AsyncRead + Unpin>(r: &mut R) -> io::Result<WirePacket> {
    let mut h = [0u8; 13];
    r.read_exact(&mut h).await?;
    let pts_us = u64::from_be_bytes([h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]]);
    let flags = h[8];
    let len = u32::from_be_bytes([h[9], h[10], h[11], h[12]]) as usize;
    if pts_us == u64::MAX && len == 0 {
        return Ok(WirePacket::Reconfigure(read_header(r).await?));
    }
    if flags & FLAG_BARRIER != 0 && len == 8 {
        let mut id = [0u8; 8];
        r.read_exact(&mut id).await?;
        return Ok(WirePacket::Barrier(u64::from_be_bytes(id)));
    }
    if len > MAX_PACKET {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("a {len} byte video packet"),
        ));
    }
    let mut data = vec![0u8; len];
    r.read_exact(&mut data).await?;
    Ok(WirePacket::Access(AccessUnit {
        pts_us,
        config: flags & 1 != 0,
        keyframe: flags & 2 != 0,
        data,
    }))
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("H.264 decode failed: {0}")]
pub struct DecodeError(pub(crate) String);

pub struct Decoder {
    inner: openh264::decoder::Decoder,
    /// The planes of a frame given back, which the next picture is copied into instead of 3.6 MB of new planes for
    /// a 1080 by 2400 screen (decision D1174).
    spare: Option<(Vec<u8>, Vec<u8>, Vec<u8>)>,
}

impl Decoder {
    pub fn new() -> Result<Decoder, DecodeError> {
        openh264::decoder::Decoder::new()
            .map(|inner| Decoder { inner, spare: None })
            .map_err(|e| DecodeError(e.to_string()))
    }

    /// Feeds one Annex-B packet. Config packets and packets that complete no picture return `None`.
    pub fn decode(&mut self, annex_b: &[u8]) -> Result<Option<Frame>, DecodeError> {
        let yuv = self
            .inner
            .decode(annex_b)
            .map_err(|e| DecodeError(e.to_string()))?;
        Ok(yuv.map(|yuv| {
            let (w, h) = yuv.dimensions();
            let (ys, us, vs) = yuv.strides();
            let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
            let (y, u, v) = self.spare.take().unwrap_or_default();
            Frame::from_i420(
                w as u32,
                h as u32,
                tight(yuv.y(), ys, w, h, y),
                tight(yuv.u(), us, cw, ch, u),
                tight(yuv.v(), vs, cw, ch, v),
            )
        }))
    }

    /// Takes back a frame its caller is done with, for the next picture's planes.
    pub fn recycle(&mut self, frame: Frame) {
        self.spare = Some(frame.into_planes());
    }
}

/// openh264 as it is given the iOS display stream, and a recording to copy: a High profile stream is told to it as
/// profile 66 (decision D840).
pub struct DisplayStream(Decoder);

impl DisplayStream {
    pub fn new() -> Result<DisplayStream, DecodeError> {
        Decoder::new().map(DisplayStream)
    }

    /// [`Decoder::decode`], for the pictures of that stream.
    pub fn decode(&mut self, annex_b: &[u8]) -> Result<Option<Frame>, DecodeError> {
        self.0.decode(&crate::sps::as_baseline(annex_b))
    }

    /// [`Decoder::recycle`].
    pub fn recycle(&mut self, frame: Frame) {
        self.0.recycle(frame);
    }
}

fn tight(plane: &[u8], stride: usize, w: usize, h: usize, mut out: Vec<u8>) -> Vec<u8> {
    out.clear();
    if stride == w {
        out.extend_from_slice(&plane[..w * h]);
        return out;
    }
    out.reserve(w * h);
    for row in 0..h {
        out.extend_from_slice(&plane[row * stride..row * stride + w]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openh264_gives_the_pictures_ffmpeg_gives_on_a_capture_of_the_ios_stream() {
        let mut decoder = DisplayStream::new().unwrap();
        crate::ipad::gives_ffmpegs_pictures(|unit| decoder.decode(unit).unwrap());
    }

    #[test]
    fn a_frame_given_back_holds_the_next_picture_and_the_pictures_stay_ffmpegs() {
        let mut decoder = DisplayStream::new().unwrap();
        let (mut given, mut reused) = (None, 0);
        crate::ipad::gives_ffmpegs_pictures(|unit| {
            let frame = decoder.decode(unit).unwrap()?;
            reused += usize::from(given == Some(frame.y.as_ptr()));
            let copy = frame.clone();
            given = Some(frame.y.as_ptr());
            decoder.recycle(frame);
            Some(copy)
        });
        assert_eq!(reused, 94);
    }
}
