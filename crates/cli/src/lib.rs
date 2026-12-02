//! The `phonedriver` command line, daemon and their wire types.

mod assertion;
mod beam;
mod bisect;
mod bug;
mod camera;
mod chaos;
pub mod client;
pub mod commands;
pub mod compare;
pub mod daemon;
#[cfg(windows)]
mod detach;
mod dev;
pub mod diffbuilds;
pub mod doctor;
mod envfile;
pub mod expose;
pub mod farm;
mod ghost;
mod heatmap;
pub mod init;
mod ios_wifi;
mod lean;
pub mod live;
mod matrix;
pub mod mcp;
pub mod ocr;
mod paths;
mod private;
mod profile;
mod recipe;
mod scene;
pub mod start;
mod storeshots;
mod variables;
mod watchphone;
pub mod why;
pub mod wire;
#[cfg(feature = "android")]
pub mod wireless;
