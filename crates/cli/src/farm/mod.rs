//! The private phone farm: devices on other machines reached over `ssh host phonedriver daemon --stdio`, declared in
//! `phonedriver.toml` (decisions D405 to D412).

pub mod bridge;
pub mod config;
pub mod frame;
pub mod link;
pub mod report;
