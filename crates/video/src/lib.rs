//! H.264 decoding and the latest-frame store behind screenshots and the settle detector (architecture 8).

pub mod frame_store;
pub mod h264;
pub mod heat;
pub mod image;
pub mod marks;
pub mod receive;
pub mod record;
pub mod rtp;
pub mod stream;
#[cfg(target_os = "macos")]
pub mod vt;
