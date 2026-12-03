use super::{DeviceCore, Result, ShellReply, ShellRequest};
use crate::error::{Error, Op};
use crate::sensor::SensorOp;
use crate::settings::{SettingOp, SettingReply};
use async_trait::async_trait;

/// The world around the apps: settings, sensors, the shell, the dressed status bar and whole-device snapshots.
#[async_trait]
pub trait DeviceEnvironment: DeviceCore {
    /// Reads, dresses or puts back the screen for a recording (decision D315).
    async fn demo(&self, _step: &crate::demo::DemoStep) -> Result<Vec<crate::demo::Before>> {
        Err(Error::Unsupported {
            op: Op::Demo,
            reason: "this device has no status bar phonedriver can dress; Android devices and the iOS Simulator do",
        })
    }
    /// Reads or writes the environment a run depends on (decision D465): locale, time zone, clock, font scale, theme
    /// and animation scale.
    async fn env(&self, _step: &crate::env::EnvStep) -> Result<crate::env::Values> {
        Err(Error::Unsupported {
            op: Op::Env,
            reason: "this device's locale, clock, font and theme are not pinned by phonedriver; an emulator and the iOS Simulator are",
        })
    }
    /// System settings as typed reads and writes: the index of what there is, one value, or a write (which answers
    /// with the value afterwards).
    async fn setting(&self, _op: SettingOp) -> Result<SettingReply> {
        Err(Error::Unsupported {
            op: Op::Setting,
            reason: "this device has no settings to read or write by key (Android 17 has them); use `shell`, or the Settings app",
        })
    }
    /// Saves the whole state of the device (an emulator's disk, memory and running apps) under `name` and returns how
    /// big the saved state is, when the device can say.
    async fn snapshot_save(&self, _name: &str) -> Result<Option<u64>> {
        Err(Error::Unsupported {
            op: Op::App,
            reason: "this device cannot save its whole state; an app's data can be saved with `checkpoint --app`",
        })
    }
    /// Puts the whole state saved under `name` back. The device's apps, screen and connections are the saved ones
    /// when it returns, so everything read from it before is out of date.
    async fn snapshot_load(&self, _name: &str) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::App,
            reason: "this device cannot put its whole state back",
        })
    }
    /// Deletes the state saved under `name`.
    async fn snapshot_delete(&self, _name: &str) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::App,
            reason: "this device keeps no saved state",
        })
    }
    /// Sets what the device senses (decision D485): its place, until it is cleared.
    async fn sensor(&self, _op: SensorOp) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::Sensor,
            reason: "this device cannot be given a place to be",
        })
    }
    /// Runs a command in the device's shell and waits for it, killing it after `req.timeout`.
    async fn shell(&self, _req: &ShellRequest) -> Result<ShellReply> {
        Err(Error::Unsupported {
            op: Op::Shell,
            reason: "this device has no shell",
        })
    }
}
