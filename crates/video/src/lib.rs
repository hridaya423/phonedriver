//! H.264 decoding and the latest-frame store behind screenshots and the settle detector (architecture 8).

pub mod codes;
pub mod compose;
pub mod frame_store;
pub mod h264;
pub mod icons;
pub mod image;
#[cfg(test)]
mod ipad;
pub mod marks;
pub mod pan;
pub mod receive;
pub mod record;
pub mod rtp;
mod sps;
pub mod stream;
#[cfg(target_os = "macos")]
pub mod vt;
