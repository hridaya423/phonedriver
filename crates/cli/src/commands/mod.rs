//! The CLI verbs: argument parsing, the request each one sends, and how the reply prints.

use std::io::{IsTerminal, Read};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use base64::Engine;
use clap::builder::BoolishValueParser;
use clap::{Parser, Subcommand};
use serde_json::{Value, json};

use crate::client::{Client, Failure};
#[cfg(feature = "android")]
use crate::daemon::android::AdbSource;
use crate::daemon::ios::{PhysicalSource, SimSource};
use crate::daemon::sources::Sources;
use crate::daemon::trace::TraceOptions;
use crate::daemon::{Config, Daemon, socket};
use phonedriver_core::device::DisplayMode;
use phonedriver_core::error::{Category, STOPPED_ANSWERING, span};
use phonedriver_core::render::{json_safe, plural};
use phonedriver_core::scope::AppScope;

use crate::paths;
use crate::variables;
use crate::wire::{
    ActionResult, Approval, BatchResult, Crashed, DeviceEntry, FieldResult, Kind, Observation,
    ScreenshotResult, ShellResult, Transient, VERSION,
};

mod act;
mod cli;
mod daemon;
mod device;
mod dispatch;
mod environment;
mod look;
mod replay;
#[cfg(test)]
mod reply_tests;
mod run;
mod save;
mod scenes;
mod screens;
mod show;
mod steps;
mod teach;
#[cfg(test)]
mod tests;
mod verb_fields;
mod verbs;

use self::act::*;
pub use self::cli::*;
use self::daemon::*;
pub(crate) use self::device::*;
use self::dispatch::*;
pub(crate) use self::environment::*;
pub(crate) use self::look::*;
pub(crate) use self::replay::*;
pub use self::run::*;
pub(crate) use self::save::*;
use self::scenes::*;
pub(crate) use self::screens::*;
pub(crate) use self::show::*;
pub(crate) use self::steps::*;
pub(crate) use self::teach::*;
pub(crate) use self::verb_fields::*;
pub use self::verbs::*;
