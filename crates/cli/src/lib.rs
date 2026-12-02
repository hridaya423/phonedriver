//! The `phonedriver` command line, daemon and their wire types.

mod assertion;
mod bisect;
pub mod client;
pub mod commands;
pub mod compare;
pub mod daemon;
#[cfg(windows)]
mod detach;
mod dev;
pub mod doctor;
pub mod expose;
pub mod farm;
pub mod init;
mod ios_wifi;
mod lean;
pub mod live;
pub mod mcp;
pub mod ocr;
mod paths;
mod private;
mod scene;
pub mod start;
mod variables;
pub mod why;
pub mod wire;
#[cfg(feature = "android")]
pub mod wireless;
