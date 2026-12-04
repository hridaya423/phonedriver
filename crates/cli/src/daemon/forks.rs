//! `fork`: copies of a device, remembered in `forks.json` under the daemon's home so that `fork rm` deletes only what
//! phonedriver made (decision D159).

use std::path::Path;
use std::time::Instant;

use phonedriver_core::error::{DeviceSummary, Error};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Asked, Daemon, DeviceSource, named, names};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(super) struct Record {
    id: String,
    of: String,
    name: String,
    number: u32,
    /// The boot the copy was made in, for a source whose ids another device can take later (an emulator's port).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    boot_id: Option<String>,
}

fn file(home: &Path) -> std::path::PathBuf {
    home.join("forks.json")
}

/// The forks `forks.json` holds; none when there is no file. A file that cannot be read is an error naming it, never
/// an empty list: the next write would forget every running fork in it (decision D1163).
fn load(home: &Path) -> Result<Vec<Record>, Error> {
    let path = file(home);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(Error::Refused {
                detail: format!("cannot read {}: {e}", path.display()),
            });
        }
    };
    serde_json::from_slice(&bytes).map_err(|e| Error::Refused {
        detail: format!(
            "{} is not a list of forks ({e}), so no fork is made or removed: it is how phonedriver knows which copies are its own. Fix or move the file; `fork list` then shows what it holds",
            path.display()
        ),
    })
}

/// The serials of the Android emulators `forks.json` holds.
#[cfg(feature = "android")]
pub(super) fn android_serials(home: &Path) -> Result<Vec<String>, Error> {
    Ok(load(home)?
        .into_iter()
        .filter_map(|r| r.id.strip_prefix("android:").map(str::to_string))
        .collect())
}

/// Reads `forks.json`, changes it with `change` and writes it back, one change at a time: a fork that boots for
/// minutes must not write back what the file held before another fork or `fork rm` changed it.
fn update(home: &Path, change: impl FnOnce(&mut Vec<Record>)) -> Result<(), Error> {
    static FILE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = FILE.lock().unwrap_or_else(|e| e.into_inner());
    let mut records = load(home)?;
    change(&mut records);
    save(home, &records)
}

fn save(home: &Path, records: &[Record]) -> Result<(), Error> {
    let tmp = file(home).with_extension("json.tmp");
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(home)?;
        std::fs::write(&tmp, serde_json::to_vec_pretty(records)?)?;
        std::fs::rename(&tmp, file(home))
    };
    write().map_err(|e| Error::Transport {
        detail: format!("cannot write {}: {e}", file(home).display()),
    })
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct ForkParams {
    device: Option<String>,
    n: Option<usize>,
    #[serde(default)]
    stop: bool,
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct RmParams {
    #[serde(default)]
    ids: Vec<String>,
    #[serde(default)]
    all: bool,
}

const MOST_AT_ONCE: usize = 16;

impl Daemon {
    /// The session that holds `id` right now, if one does.
    fn holder(&self, id: &str) -> Option<String> {
        let actors = self.actors.lock().unwrap_or_else(|e| e.into_inner());
        let held = actors
            .get(id)
            .filter(|a| !a.jobs.is_closed())
            .map(|a| a.held.borrow().clone())?;
        let live = held.live();
        held.session.filter(|_| live)
    }

    /// The device a request names, among those that are on and those that are off.
    async fn forkable(&self, requested: Option<&str>) -> Result<DeviceSummary, Error> {
        let on = self
            .source
            .list_asking(&|_| false, requested.map_or(Asked::All, Asked::Named))
            .await?;
        let mut every: Vec<DeviceSummary> = on
            .iter()
            .map(|l| DeviceSummary {
                id: l.id.clone(),
                model: l.model.clone(),
                os: l.os.clone().unwrap_or_default(),
            })
            .collect();
        every.extend(self.source.off().await);
        let Some(requested) = requested else {
            return match on.as_slice() {
                [one] => Ok(DeviceSummary {
                    id: one.id.clone(),
                    model: one.model.clone(),
                    os: one.os.clone().unwrap_or_default(),
                }),
                _ => Err(Error::AmbiguousDevice { connected: every }),
            };
        };
        let found: Vec<&DeviceSummary> = every
            .iter()
            .filter(|d| named(requested, &d.id, &d.model))
            .collect();
        match found.as_slice() {
            [one] => Ok((*one).clone()),
            [] => Err(Error::Refused {
                detail: format!(
                    "no device named \"{requested}\" to fork; devices: {}",
                    every
                        .iter()
                        .map(|d| format!("{} ({})", d.id, d.model))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            }),
            several => Err(Error::Refused {
                detail: format!(
                    "{} devices are called \"{requested}\": {}; name one by its id",
                    several.len(),
                    several
                        .iter()
                        .map(|d| d.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            }),
        }
    }

    pub(super) async fn fork(&self, _session: &str, p: ForkParams) -> Result<Value, Error> {
        let count = p.n.unwrap_or(1);
        if count == 0 || count > MOST_AT_ONCE {
            return Err(Error::Refused {
                detail: format!("fork makes 1 to {MOST_AT_ONCE} copies at a time, not {count}"),
            });
        }
        let _one_at_a_time = self.forking.lock().await;
        let source = self.forkable(p.device.as_deref()).await?;
        if p.stop {
            let mut stops = vec![source.id.clone()];
            stops.extend(self.source.fork_stops(&source.id).await?);
            if let Some((id, holder)) = stops
                .iter()
                .find_map(|id| self.holder(id).map(|holder| (id, holder)))
            {
                return Err(Error::Refused {
                    detail: format!(
                        "{id} is held by session {holder}, so it is not stopped for a copy; nothing was touched"
                    ),
                });
            }
        }
        let first = load(&self.home)?
            .iter()
            .filter(|r| r.of == source.id)
            .map(|r| r.number)
            .max()
            .unwrap_or(0)
            + 1;
        let names: Vec<String> = (0..count as u32)
            .map(|i| format!("{} (fork {})", source.model, first + i))
            .collect();
        let began = Instant::now();
        let made = self.source.fork(&source.id, &names, p.stop).await?;
        update(&self.home, |records| {
            for (i, device) in made.devices.iter().enumerate() {
                records.push(Record {
                    id: device.id.clone(),
                    of: source.id.clone(),
                    name: device.model.clone(),
                    number: first + i as u32,
                    boot_id: made.boot_ids.get(i).cloned().flatten(),
                });
            }
        })?;
        let mut out = json!({
            "of": source.id,
            "of_model": source.model,
            "forks": made.devices,
            "ms": began.elapsed().as_millis() as u64,
        });
        if !made.stopped.is_empty() {
            out["stopped"] = json!(made.stopped);
        }
        Ok(out)
    }

    /// The forks that still exist, with where each came from and whether it is on. A fork deleted by hand is
    /// forgotten here.
    pub(super) async fn fork_list(&self) -> Result<Value, Error> {
        let records = load(&self.home)?;
        let on = self.source.list().await.unwrap_or_default();
        let off = self.source.off().await;
        let mut gone = Vec::new();
        let mut out = Vec::new();
        for r in records {
            let state = if on.iter().any(|l| l.id == r.id) {
                if self.is_another(&r).await.unwrap_or(false) {
                    gone.push(r.id);
                    continue;
                }
                "booted"
            } else if off.iter().any(|d| d.id == r.id) {
                "off"
            } else {
                gone.push(r.id);
                continue;
            };
            let os = on
                .iter()
                .find(|l| l.id == r.id)
                .and_then(|l| l.os.clone())
                .or_else(|| off.iter().find(|d| d.id == r.id).map(|d| d.os.clone()))
                .unwrap_or_default();
            out.push(json!({
                "id": r.id, "model": r.name, "os": os, "of": r.of, "state": state,
                "leased_by": self.holder(&r.id),
            }));
        }
        if !gone.is_empty() {
            update(&self.home, |records| {
                records.retain(|r| !gone.contains(&r.id))
            })?;
        }
        Ok(json!({"forks": out}))
    }

    pub(super) async fn fork_rm(&self, p: RmParams) -> Result<Value, Error> {
        if p.ids.is_empty() == !p.all {
            return Err(Error::Refused {
                detail: "fork rm takes the ids of forks, or --all".into(),
            });
        }
        let records = load(&self.home)?;
        let mut targets: Vec<Record> = Vec::new();
        if p.all {
            targets = records.clone();
        }
        for wanted in &p.ids {
            match records.iter().find(|r| names(&r.id, wanted)) {
                Some(r) => targets.push(r.clone()),
                None => {
                    return Err(Error::Refused {
                        detail: format!(
                            "{wanted} is not a fork phonedriver made, so it is not removed; `fork list` shows the forks"
                        ),
                    });
                }
            }
        }
        for r in &targets {
            if let Some(holder) = self.holder(&r.id) {
                return Err(Error::Refused {
                    detail: format!(
                        "{} is held by session {holder}; nothing was removed. Release it there, then remove it",
                        r.id
                    ),
                });
            }
        }
        let mut removed = Vec::new();
        let mut forgotten = Vec::new();
        for r in targets {
            let gone = self
                .source
                .list()
                .await
                .unwrap_or_default()
                .iter()
                .all(|l| l.id != r.id)
                && self.source.off().await.iter().all(|d| d.id != r.id);
            if !gone && self.is_another(&r).await? {
                forgotten.push(r.id.clone());
            } else {
                if !gone {
                    self.source.unfork(&r.id).await?;
                }
                self.actors
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&r.id);
                removed.push(r.id.clone());
            }
            update(&self.home, |records| records.retain(|k| k.id != r.id))?;
        }
        let mut out = json!({"removed": removed});
        if !forgotten.is_empty() {
            out["forgotten"] = json!(forgotten);
        }
        Ok(out)
    }

    /// Whether the device listed under a fork's id is no longer that fork: an emulator that started later on the
    /// port of one that stopped takes its serial, and must not be stopped for it.
    async fn is_another(&self, r: &Record) -> Result<bool, Error> {
        let Some(was) = &r.boot_id else {
            return Ok(false);
        };
        Ok(self.source.boot_id(&r.id).await?.as_ref() != Some(was))
    }
}
