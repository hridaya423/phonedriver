//! iOS devices: simulators through `simctl` and the PhonedriverRunner.

pub mod axp;
pub mod cmio;
pub mod coredevice;
mod covered;
pub mod crash;
pub mod ddi;
pub mod device;
pub mod discovery;
pub mod display;
pub mod dtx;
pub mod heartbeat;
pub mod hid;
pub mod lan;
pub mod map;
mod meters;
pub mod offer;
pub mod pasteboard;
pub mod pcap;
pub mod rax;
pub mod remote;
pub mod runner;
pub mod setup;
pub mod simdata;
mod simenv;
mod simfiles;
pub mod simfork;
pub mod simio;
mod simnotify;
mod simsight;
pub mod simtree;
pub mod simulator;
pub mod team;
#[cfg(feature = "testing")]
pub mod testbed;
pub mod touch;
pub mod transport;
pub mod xray;
