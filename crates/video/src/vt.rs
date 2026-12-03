//! H.264 decoded by VideoToolbox, the Mac's own decoder, for the iOS display stream (decision D758).

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::ptr::{self, NonNull};

use objc2_core_foundation::CFRetained;
use objc2_core_media::{
    CMBlockBuffer, CMFormatDescription, CMSampleBuffer, CMTime,
    CMVideoFormatDescriptionCreateFromH264ParameterSets, kCMBlockBufferAssureMemoryNowFlag,
};
use objc2_core_video::{
    CVImageBuffer, CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane,
    CVPixelBufferGetHeightOfPlane, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidthOfPlane,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
};
use objc2_video_toolbox::{
    VTDecodeFrameFlags, VTDecodeInfoFlags, VTDecompressionOutputCallbackRecord,
    VTDecompressionSession,
};

use crate::frame_store::Frame;
use crate::h264::DecodeError;

const NAL_FIRST_SLICE: u8 = 1;
const NAL_IDR_SLICE: u8 = 5;
const NAL_SPS: u8 = 7;
const NAL_PPS: u8 = 8;
const LENGTH_BYTES: i32 = 4;

type Decoded = Option<Result<Frame, DecodeError>>;

struct Open {
    format: CFRetained<CMFormatDescription>,
    session: CFRetained<VTDecompressionSession>,
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: the session is live until this call, and nothing decodes with it after.
        unsafe { self.session.invalidate() };
    }
}

/// An H.264 decoder that gives the same pictures as `h264::Decoder`, decoded by the Mac.
#[derive(Default)]
pub struct VideoToolbox {
    sps: Vec<u8>,
    pps: Vec<u8>,
    open: Option<Open>,
}

impl VideoToolbox {
    pub fn new() -> Result<VideoToolbox, DecodeError> {
        Ok(VideoToolbox::default())
    }

    /// Feeds one Annex-B packet. Config packets and packets that complete no picture return `None`.
    pub fn decode(&mut self, annex_b: &[u8]) -> Result<Option<Frame>, DecodeError> {
        let mut sample = Vec::with_capacity(annex_b.len() + 16);
        let mut picture = false;
        for nal in nal_units(annex_b) {
            let kind = nal[0] & 0x1f;
            let held = match kind {
                NAL_SPS => &mut self.sps,
                NAL_PPS => &mut self.pps,
                _ => {
                    picture |= (NAL_FIRST_SLICE..=NAL_IDR_SLICE).contains(&kind);
                    sample.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                    sample.extend_from_slice(nal);
                    continue;
                }
            };
            if held != nal {
                *held = nal.to_vec();
                self.open = None;
            }
        }
        if !picture {
            return Ok(None);
        }
        let open = match self.open.take() {
            Some(open) => open,
            None => open(&self.sps, &self.pps)?,
        };
        let frame = decode(&open, &sample)?;
        self.open = Some(open);
        Ok(Some(frame))
    }
}

/// The NAL units of an Annex-B packet, without their start codes.
fn nal_units(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i..i + 3] == [0, 0, 1] {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let ends: Vec<usize> = starts
        .iter()
        .skip(1)
        .map(|next| next - 3)
        .chain([data.len()])
        .collect();
    starts.into_iter().zip(ends).filter_map(|(from, to)| {
        let nal = &data[from..to.max(from)];
        let kept = nal.iter().rposition(|&b| b != 0)? + 1;
        Some(&nal[..kept])
    })
}

fn failed(what: &str, status: i32) -> DecodeError {
    DecodeError(format!("VideoToolbox {what} failed with {status}"))
}

fn made<T: objc2_core_foundation::Type>(
    what: &str,
    status: i32,
    out: *const T,
) -> Result<CFRetained<T>, DecodeError> {
    match NonNull::new(out.cast_mut()) {
        // SAFETY: a create call that succeeded hands over one retain of the object.
        Some(out) if status == 0 => Ok(unsafe { CFRetained::from_raw(out) }),
        _ => Err(failed(what, status)),
    }
}

fn open(sps: &[u8], pps: &[u8]) -> Result<Open, DecodeError> {
    let (Some(sps_at), Some(pps_at)) = (
        (!sps.is_empty()).then(|| NonNull::from(&sps[0])),
        (!pps.is_empty()).then(|| NonNull::from(&pps[0])),
    ) else {
        return Err(DecodeError(
            "a picture came before its parameter sets".into(),
        ));
    };
    let mut sets = [sps_at, pps_at];
    let mut sizes = [sps.len(), pps.len()];
    let mut format: *const CMFormatDescription = ptr::null();
    // SAFETY: both arrays hold two entries that outlive the call, and `format` is a valid out pointer.
    let status = unsafe {
        CMVideoFormatDescriptionCreateFromH264ParameterSets(
            None,
            sets.len(),
            NonNull::from(&mut sets).cast(),
            NonNull::from(&mut sizes).cast(),
            LENGTH_BYTES,
            NonNull::from(&mut format),
        )
    };
    let format = made("format description", status, format)?;
    let callback = VTDecompressionOutputCallbackRecord {
        decompressionOutputCallback: Some(decoded),
        decompressionOutputRefCon: ptr::null_mut(),
    };
    let mut session: *mut VTDecompressionSession = ptr::null_mut();
    // SAFETY: the record is read during the call, the callback matches its type, and `session` is a valid out
    // pointer.
    let status = unsafe {
        VTDecompressionSession::create(
            None,
            &format,
            None,
            None,
            &callback,
            NonNull::from(&mut session),
        )
    };
    let session = made("session", status, session)?;
    Ok(Open { format, session })
}

fn decode(open: &Open, sample: &[u8]) -> Result<Frame, DecodeError> {
    let mut block: *mut CMBlockBuffer = ptr::null_mut();
    // SAFETY: a null memory block with the default allocator asks for `sample.len()` new bytes.
    let status = unsafe {
        CMBlockBuffer::create_with_memory_block(
            None,
            ptr::null_mut(),
            sample.len(),
            None,
            ptr::null(),
            0,
            sample.len(),
            kCMBlockBufferAssureMemoryNowFlag,
            NonNull::from(&mut block),
        )
    };
    let block = made("block buffer", status, block)?;
    // SAFETY: the block was allocated with room for exactly these bytes.
    let status = unsafe {
        CMBlockBuffer::replace_data_bytes(NonNull::from(&sample[0]).cast(), &block, 0, sample.len())
    };
    if status != 0 {
        return Err(failed("copy", status));
    }
    let size = sample.len();
    let mut buffer: *mut CMSampleBuffer = ptr::null_mut();
    // SAFETY: one sample, no timing, and one size that is the block's length.
    let status = unsafe {
        CMSampleBuffer::create_ready(
            None,
            Some(&block),
            Some(&open.format),
            1,
            0,
            ptr::null(),
            1,
            &size,
            NonNull::from(&mut buffer),
        )
    };
    let buffer = made("sample buffer", status, buffer)?;
    let mut out: Decoded = None;
    // SAFETY: with no asynchronous flag the callback runs before the call returns, so `out` outlives it.
    let status = unsafe {
        open.session.decode_frame(
            &buffer,
            VTDecodeFrameFlags(0),
            ptr::from_mut(&mut out).cast(),
            ptr::null_mut(),
        )
    };
    if status != 0 {
        return Err(failed("decode", status));
    }
    out.unwrap_or_else(|| Err(DecodeError("VideoToolbox gave no picture".into())))
}

unsafe extern "C-unwind" fn decoded(
    _session: *mut c_void,
    out: *mut c_void,
    status: i32,
    _flags: VTDecodeInfoFlags,
    image: *mut CVImageBuffer,
    _shown: CMTime,
    _lasting: CMTime,
) {
    // SAFETY: `out` is the `Decoded` that `decode` passed for this frame and is waiting on.
    let out = unsafe { &mut *out.cast::<Decoded>() };
    // SAFETY: the image, when there is one, is valid for the length of this callback.
    *out = Some(match unsafe { image.as_ref() } {
        Some(image) if status == 0 => copy(image),
        _ => Err(failed("decode", status)),
    });
}

/// The picture of a bi-planar 4:2:0 buffer as tightly packed planes.
fn copy(image: &CVImageBuffer) -> Result<Frame, DecodeError> {
    let format = CVPixelBufferGetPixelFormatType(image);
    if format != kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        && format != kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
    {
        return Err(DecodeError(format!(
            "VideoToolbox gave pixel format {format:#010x}"
        )));
    }
    // SAFETY: a buffer the decoder handed out can be locked for reading.
    let status = unsafe { CVPixelBufferLockBaseAddress(image, CVPixelBufferLockFlags::ReadOnly) };
    if status != 0 {
        return Err(failed("lock", status));
    }
    let (width, height) = (
        CVPixelBufferGetWidthOfPlane(image, 0),
        CVPixelBufferGetHeightOfPlane(image, 0),
    );
    let (half_w, half_h) = (width.div_ceil(2), height.div_ceil(2));
    let row = |plane: usize, at: usize, len: usize| {
        let base = CVPixelBufferGetBaseAddressOfPlane(image, plane).cast::<u8>();
        let stride = CVPixelBufferGetBytesPerRowOfPlane(image, plane);
        // SAFETY: the buffer is locked, `at` is under the plane's height and `len` within its row.
        unsafe { std::slice::from_raw_parts(base.add(at * stride), len) }
    };
    let mut y = Vec::with_capacity(width * height);
    for at in 0..height {
        y.extend_from_slice(row(0, at, width));
    }
    let (mut u, mut v) = (
        Vec::with_capacity(half_w * half_h),
        Vec::with_capacity(half_w * half_h),
    );
    for at in 0..half_h {
        for &[cb, cr] in row(1, at, 2 * half_w).as_chunks::<2>().0 {
            u.push(cb);
            v.push(cr);
        }
    }
    // SAFETY: locked above with the same flags.
    unsafe { CVPixelBufferUnlockBaseAddress(image, CVPixelBufferLockFlags::ReadOnly) };
    Ok(Frame::from_i420(width as u32, height as u32, y, u, v))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::h264::{Decoder, WirePacket, read_header, read_packet};
    use crate::rtp::{Depacketizer, Event};

    const IPAD: &[u8] = include_bytes!("../tests/fixtures/ipad_testbed_h264.rtp");
    const AGENT: &[u8] = include_bytes!("../tests/fixtures/settings_scroll.h264");

    pub(crate) fn ipad_units() -> Vec<Vec<u8>> {
        let mut depacketizer = Depacketizer::new();
        let mut rest = IPAD;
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

    async fn agent_units() -> Vec<Vec<u8>> {
        let mut rest = AGENT;
        read_header(&mut rest).await.unwrap();
        let mut units = Vec::new();
        while let Ok(packet) = read_packet(&mut rest).await {
            if let WirePacket::Access(unit) = packet {
                units.push(unit.data);
            }
        }
        units
    }

    fn same_pictures(units: &[Vec<u8>]) -> usize {
        let mut software = Decoder::new().unwrap();
        let mut hardware = VideoToolbox::new().unwrap();
        let mut pictures = 0;
        for (i, unit) in units.iter().enumerate() {
            let expected = software.decode(unit).unwrap();
            let got = hardware.decode(unit).unwrap();
            let Some(expected) = expected else {
                assert!(got.is_none(), "unit {i} is no picture");
                continue;
            };
            let got = got.unwrap_or_else(|| panic!("unit {i} gave no picture"));
            assert_eq!((got.width, got.height), (expected.width, expected.height));
            assert!(got.y == expected.y, "unit {i}: the luma differs");
            assert!(got.u == expected.u, "unit {i}: the U plane differs");
            assert!(got.v == expected.v, "unit {i}: the V plane differs");
            pictures += 1;
        }
        pictures
    }

    /// FNV-1a over the 64-bit little-endian words of every plane of the 95 pictures ffmpeg 8 decodes from the
    /// capture. openh264 gives other pictures from the third on (decision D758).
    const IPAD_PICTURES: u64 = 0x2428_cc61_db65_05e3;

    fn fnv(mut hash: u64, bytes: &[u8]) -> u64 {
        for &word in bytes.as_chunks::<8>().0 {
            let word = u64::from_le_bytes(word);
            hash = (hash ^ word).wrapping_mul(0x100_0000_01b3);
        }
        hash
    }

    #[test]
    fn video_toolbox_gives_the_pictures_ffmpeg_gives_on_a_capture_of_the_ios_stream() {
        let mut hardware = VideoToolbox::new().unwrap();
        let (mut planes, mut pictures) = (Vec::new(), 0);
        for unit in ipad_units() {
            if let Some(frame) = hardware.decode(&unit).unwrap() {
                pictures += 1;
                planes.extend_from_slice(&frame.y);
                planes.extend_from_slice(&frame.u);
                planes.extend_from_slice(&frame.v);
            }
        }
        assert_eq!(pictures, 95);
        assert_eq!(fnv(0xcbf2_9ce4_8422_2325, &planes), IPAD_PICTURES);
    }

    #[tokio::test]
    async fn video_toolbox_gives_the_pictures_openh264_gives_on_the_agent_s_stream() {
        assert!(same_pictures(&agent_units().await) >= 10);
    }

    #[test]
    fn a_picture_before_any_parameter_sets_is_an_error_and_the_stream_recovers() {
        let units = ipad_units();
        let mut hardware = VideoToolbox::new().unwrap();
        let inter = [0, 0, 0, 1, 0x41, 0x9a, 0x00];
        assert!(hardware.decode(&inter).is_err());
        assert!(hardware.decode(&units[0]).unwrap().is_some());
    }

    #[test]
    fn a_broken_picture_is_an_error_and_the_next_keyframe_decodes() {
        let units = ipad_units();
        let mut hardware = VideoToolbox::new().unwrap();
        hardware.decode(&units[0]).unwrap();
        let mut broken = vec![0, 0, 0, 1, 0x41];
        broken.extend_from_slice(&[0xff; 64]);
        assert!(hardware.decode(&broken).is_err());
        assert!(hardware.decode(&units[0]).unwrap().is_some());
    }
}
