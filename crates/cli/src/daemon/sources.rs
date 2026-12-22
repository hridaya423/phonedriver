//! Several device sources behind one: adb and simulators on a Mac.

use std::sync::Arc;

use async_trait::async_trait;
use phonedriver_core::device::{Device, DisplayMode};
use phonedriver_core::error::{DeviceSummary, Error};

use super::{Asked, Booted, DeviceSource, Forked, Listed};

/// A machine with no `xcrun` has no Simulators to ask, and one that is not a Mac has no iPhone service to ask: neither
/// is a source that could not be asked (decision D350).
fn no_xcode(e: &Error) -> bool {
    matches!(e, Error::Transport { detail } if detail.starts_with("cannot run xcrun"))
        || (cfg!(not(target_os = "macos")) && matches!(e, Error::DeviceGone { id } if id == "ios"))
}

/// Each source owns the ids that start with its prefix (`android:`, `sim:`).
pub struct Sources(pub Vec<(&'static str, Arc<dyn DeviceSource>)>);

impl Sources {
    /// The source that forks `id`: an `avd:` id is adb's.
    fn forker(&self, id: &str) -> Option<&Arc<dyn DeviceSource>> {
        let owner = if id.starts_with("avd:") {
            "android:"
        } else {
            id
        };
        self.0
            .iter()
            .find(|(prefix, _)| owner.starts_with(prefix))
            .map(|(_, source)| source)
    }
}

#[async_trait]
impl DeviceSource for Sources {
    /// The union of every source that answered. A source that fails (no adb server, no Xcode) is left out,
    /// unless every source failed; then the first error is the answer.
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        self.list_asking(&|_| false, Asked::All).await
    }

    async fn list_asking(
        &self,
        refused: &(dyn for<'x> Fn(&'x str) -> bool + Sync),
        asked: Asked<'_>,
    ) -> Result<Vec<Listed>, Error> {
        let mut out = Vec::new();
        let mut first_error = None;
        let mut answered = false;
        for (prefix, source) in &self.0 {
            if matches!(asked, Asked::Kind(kind) if kind != *prefix) {
                continue;
            }
            match source.list_asking(refused, asked).await {
                Ok(list) => {
                    answered = true;
                    out.extend(list);
                }
                Err(e) => {
                    first_error.get_or_insert(e);
                }
            }
        }
        match (answered, first_error) {
            (false, Some(e)) => Err(e),
            _ => Ok(out),
        }
    }

    /// A prefixed id (`android:emulator-5554`, `sim:<udid>`, `ios:<udid>`) asks the one source that owns it. A bare
    /// id (`emulator-5554`) asks the sources in order and stops at the first that has it, so the Android serial a
    /// caller usually means never waits on the iOS sources. The audit measured 2.05 s per call on Windows from
    /// listing physical iOS devices for an Android request. When no source that answered has it and one could not
    /// be asked, the answer says so: with the adb server unreachable and simulators present, a bare
    /// `emulator-5554` was answered with `no device "emulator-5554"; connected: sim:...` and no word about adb.
    async fn list_for(&self, requested: Option<&str>) -> Result<Vec<Listed>, Error> {
        self.list_for_asking(requested, &|_| false).await
    }

    async fn list_for_asking(
        &self,
        requested: Option<&str>,
        refused: &(dyn for<'x> Fn(&'x str) -> bool + Sync),
    ) -> Result<Vec<Listed>, Error> {
        let Some(requested) = requested else {
            return self.list_asking(refused, Asked::All).await;
        };
        if let Some((_, owner)) = self
            .0
            .iter()
            .find(|(prefix, _)| requested.starts_with(prefix))
        {
            return match owner.list_for_asking(Some(requested), refused).await {
                Err(e) if no_xcode(&e) => Ok(Vec::new()),
                other => other,
            };
        }
        let mut out = Vec::new();
        let mut errors = Vec::new();
        let mut answered = false;
        for (_, source) in &self.0 {
            match source.list_for_asking(Some(requested), refused).await {
                Ok(list) => {
                    answered = true;
                    let other = source.same_as(requested);
                    let found = list
                        .iter()
                        .any(|l| super::names(&l.id, requested) || other.as_ref() == Some(&l.id));
                    out.extend(list);
                    if found {
                        return Ok(out);
                    }
                }
                Err(e) if no_xcode(&e) => {}
                Err(e) => errors.push(e),
            }
        }
        if !answered && let Some(e) = errors.first() {
            return Err(e.clone());
        }
        if errors.is_empty() {
            return Ok(out);
        }
        Err(Error::NoDevice {
            requested: Some(requested.to_string()),
            connected: out
                .into_iter()
                .map(|l| DeviceSummary {
                    id: l.id,
                    model: l.model,
                    os: l.os.unwrap_or_default(),
                })
                .collect(),
            unasked: errors.iter().map(Error::to_string).collect(),
            off: vec![],
        })
    }

    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
        let source = self
            .0
            .iter()
            .find(|(prefix, _)| id.starts_with(prefix))
            .map(|(_, s)| s)
            .ok_or_else(|| Error::DeviceGone { id: id.to_string() })?;
        source.connect(id).await
    }

    async fn connect_on(&self, id: &str, display: DisplayMode) -> Result<Arc<dyn Device>, Error> {
        let source = self
            .0
            .iter()
            .find(|(prefix, _)| id.starts_with(prefix))
            .map(|(_, s)| s)
            .ok_or_else(|| Error::DeviceGone { id: id.to_string() })?;
        source.connect_on(id, display).await
    }

    async fn connect_again(
        &self,
        id: &str,
        display: DisplayMode,
    ) -> Result<Arc<dyn Device>, Error> {
        let source = self
            .0
            .iter()
            .find(|(prefix, _)| id.starts_with(prefix))
            .map(|(_, s)| s)
            .ok_or_else(|| Error::DeviceGone { id: id.to_string() })?;
        source.connect_again(id, display).await
    }

    async fn off(&self) -> Vec<DeviceSummary> {
        let mut out = Vec::new();
        for (_, source) in &self.0 {
            out.extend(source.off().await);
        }
        out
    }

    async fn off_named(&self, name: &str) -> Vec<DeviceSummary> {
        let mut out = Vec::new();
        for (_, source) in &self.0 {
            out.extend(source.off_named(name).await);
        }
        out
    }

    fn unanswered(&self, id: &str) -> Option<String> {
        self.0
            .iter()
            .find(|(prefix, _)| id.starts_with(prefix))
            .and_then(|(_, s)| s.unanswered(id))
    }

    fn same_as(&self, requested: &str) -> Option<String> {
        self.0.iter().find_map(|(_, s)| s.same_as(requested))
    }

    async fn tend(&self, id: &str) {
        match self.0.iter().find(|(prefix, _)| id.starts_with(prefix)) {
            Some((_, source)) => source.tend(id).await,
            None => std::future::pending().await,
        }
    }

    fn over(&self, id: &str) -> Option<String> {
        self.0
            .iter()
            .find(|(prefix, _)| id.starts_with(prefix))
            .and_then(|(_, s)| s.over(id))
    }

    async fn can_move(&self, id: &str) -> bool {
        match self.0.iter().find(|(prefix, _)| id.starts_with(prefix)) {
            Some((_, source)) => source.can_move(id).await,
            None => false,
        }
    }

    async fn stalled(&self, id: &str) {
        match self.0.iter().find(|(prefix, _)| id.starts_with(prefix)) {
            Some((_, source)) => source.stalled(id).await,
            None => std::future::pending().await,
        }
    }

    async fn is_gone(&self, id: &str) -> bool {
        match self.0.iter().find(|(prefix, _)| id.starts_with(prefix)) {
            Some((_, source)) => source.is_gone(id).await,
            None => false,
        }
    }

    fn also(&self, id: &str) -> Vec<String> {
        self.0
            .iter()
            .find(|(prefix, _)| id.starts_with(prefix))
            .map(|(_, s)| s.also(id))
            .unwrap_or_default()
    }

    fn encrypted(&self, id: &str) -> bool {
        self.0
            .iter()
            .find(|(prefix, _)| id.starts_with(prefix))
            .is_some_and(|(_, s)| s.encrypted(id))
    }

    async fn better(&self, id: &str) -> bool {
        match self.0.iter().find(|(prefix, _)| id.starts_with(prefix)) {
            Some((_, source)) => source.better(id).await,
            None => false,
        }
    }

    async fn boot(&self, name: &str) -> Result<Option<Booted>, Error> {
        for (_, source) in &self.0 {
            if let Some(booted) = source.boot(name).await? {
                return Ok(Some(booted));
            }
        }
        Ok(None)
    }

    async fn fork_stops(&self, id: &str) -> Result<Vec<String>, Error> {
        match self.forker(id) {
            Some(source) => source.fork_stops(id).await,
            None => Err(Error::DeviceGone { id: id.to_string() }),
        }
    }

    async fn fork(&self, id: &str, names: &[String], stop: bool) -> Result<Forked, Error> {
        match self.forker(id) {
            Some(source) => source.fork(id, names, stop).await,
            None => Err(Error::DeviceGone { id: id.to_string() }),
        }
    }

    async fn unfork(&self, id: &str) -> Result<(), Error> {
        match self.0.iter().find(|(prefix, _)| id.starts_with(prefix)) {
            Some((_, source)) => source.unfork(id).await,
            None => Err(Error::DeviceGone { id: id.to_string() }),
        }
    }

    async fn boot_id(&self, id: &str) -> Result<Option<String>, Error> {
        match self.0.iter().find(|(prefix, _)| id.starts_with(prefix)) {
            Some((_, source)) => source.boot_id(id).await,
            None => Ok(None),
        }
    }

    fn blocker(&self, id: &str) -> Option<&'static str> {
        self.0
            .iter()
            .find(|(prefix, _)| id.starts_with(prefix))
            .and_then(|(_, s)| s.blocker(id))
    }

    async fn hardware_serial(&self, id: &str) -> Result<Option<String>, Error> {
        match self.0.iter().find(|(prefix, _)| id.starts_with(prefix)) {
            Some((_, source)) => source.hardware_serial(id).await,
            None => Ok(None),
        }
    }
}
