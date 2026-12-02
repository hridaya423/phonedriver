//! Pure domain logic for phonedriver: geometry, elements, refs, rendering, diff, settle, errors.

pub mod alert;
pub mod audit;
pub mod calendar;
pub mod demo;
pub mod device;
pub mod diff;
pub mod drain;
pub mod element;
pub mod error;
pub mod files;
pub mod geometry;
pub mod gesture;
pub mod inject;
pub mod motion;
pub mod network;
pub mod nochange;
pub mod notice;
pub mod ocr;
pub mod orders;
pub mod perf;
pub mod prune;
pub mod raw;
pub mod refs;
pub mod render;
pub mod requests;
pub mod routes;
pub mod scope;
pub mod settings;
pub mod settle;
pub mod sight;
pub mod similar;
pub mod storage;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod text;
pub mod unlabeled;
