use phonedriver_core::device::Device;
use phonedriver_core::env::{self, EnvStep, Pin, Values};
use phonedriver_core::error::{Error, Op};
use serde_json::{Value, json};

use super::Actor;
use crate::daemon::dressing;
use crate::daemon::envlock::{self, Record};
use crate::wire::{DemoAction, DemoParams, EnvAction, EnvParams};

fn said(pins: &[Pin]) -> String {
    pins.iter()
        .map(|p| format!("{}={} (was {})", p.key, p.set, env::shown(&p.was)))
        .collect::<Vec<_>>()
        .join(", ")
}

fn listed(pins: &[Pin]) -> Value {
    json!(
        pins.iter()
            .map(|p| json!({"key": p.key, "value": p.set, "was": p.was}))
            .collect::<Vec<_>>()
    )
}

/// The writes that put `pins` back.
fn back(pins: &[Pin]) -> Vec<(String, Option<String>)> {
    pins.iter()
        .map(|p| (p.key.clone(), p.was.clone()))
        .collect()
}

/// What a pin of the status bar does not change, said where an agent could take it to change more.
fn bar_note(wants: &[(String, String)], simulator: bool) -> &'static str {
    let any = |key: &str| wants.iter().any(|(k, _)| k == key);
    match simulator {
        true if any(env::TIME) || any(env::BATTERY) || any(env::WIFI) => {
            " · the Simulator changes only the status bar: apps keep the real clock and battery, and the Mac's network"
        }
        false if any(env::TIME) => " · time sets only the status bar's clock",
        _ => "",
    }
}

fn kept(key: &str, want: &Option<String>, got: &Values) -> bool {
    let now = got
        .iter()
        .find(|(k, _)| k == key)
        .and_then(|(_, v)| v.clone());
    match want {
        Some(w) => env::holds(key, w, &now),
        None => now.is_none(),
    }
}

/// Reads again, for up to five seconds, until every key shows what it was told. Seen on the API 37 emulator: a read
/// straight after a put-back showed the old locale, theme and animation values, and the device had them right
/// a few seconds later.
async fn landed(
    device: &std::sync::Arc<dyn Device>,
    wants: &[(String, Option<String>)],
    mut got: Values,
) -> Values {
    for _ in 0..10 {
        if wants.iter().all(|(k, w)| kept(k, w, &got)) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let keys = wants.iter().map(|(k, _)| k.clone()).collect();
        if let Ok(now) = device.env(&EnvStep::Read(keys)).await {
            got = now;
        }
    }
    got
}

/// Writes the values, waits for the device to show them, and writes the ones that did not land once more. Seen on
/// the API 37 emulator, in both directions: the system writes `font_scale` back from its own configuration, so a
/// second write within a second or two of the first is undone; and a daemon killed in the middle of a pin leaves
/// the device running the rest of that pin's commands, which land after a put-back and undo it.
async fn written(
    device: &std::sync::Arc<dyn Device>,
    writes: &[(String, Option<String>)],
) -> Result<Values, Error> {
    let first = device.env(&EnvStep::Put(writes.to_vec())).await?;
    let mut got = landed(device, writes, first).await;
    let stuck: Vec<(String, Option<String>)> = writes
        .iter()
        .filter(|(k, w)| !kept(k, w, &got))
        .cloned()
        .collect();
    if !stuck.is_empty() {
        let again = device.env(&EnvStep::Put(stuck.clone())).await?;
        let later = landed(device, &stuck, again).await;
        for (k, v) in later {
            match got.iter_mut().find(|(g, _)| *g == k) {
                Some(slot) => slot.1 = v,
                None => got.push((k, v)),
            }
        }
    }
    Ok(got)
}

impl Actor {
    pub(super) async fn env(&mut self, p: EnvParams) -> Result<Value, Error> {
        let device = self.device()?;
        let store = self.ledger_key(device.as_ref()).await?;
        let left = self.env_put_back_when_left(&device, &store).await?;
        let mut reply = match p.action {
            None => self.env_status(&device, &store).await?,
            Some(EnvAction::Set) => self.env_set(&device, &store, p).await?,
            Some(EnvAction::Restore)
                if p.scoped
                    && envlock::read(&self.home, &store)
                        .map_err(|detail| Error::Transport { detail })?
                        .is_some_and(|r| !r.scoped) =>
            {
                json!({"state": "pinned", "line": "env: that pin is a person's; left as it is"})
            }
            Some(EnvAction::Restore) => self.env_restore(&device, &store).await?,
        };
        if let Some(left) = left {
            reply["left"] = json!(left);
            let line = reply["line"].as_str().unwrap_or_default().to_string();
            reply["line"] = json!(format!("{left}\n{line}"));
        }
        Ok(reply)
    }

    /// A pin a replay made for its own run, by a daemon that is gone, belongs to a run that is over.
    pub(super) async fn env_recover(&mut self) -> Result<(), Error> {
        let kept_any = std::fs::read_dir(self.home.join("env-before"))
            .map(|mut d| d.next().is_some())
            .unwrap_or(false);
        if kept_any && let Ok(device) = self.device() {
            let store = self.ledger_key(device.as_ref()).await?;
            self.env_put_back_when_left(&device, &store).await?;
        }
        Ok(())
    }

    async fn env_put_back_when_left(
        &mut self,
        device: &std::sync::Arc<dyn Device>,
        store: &str,
    ) -> Result<Option<String>, Error> {
        let stored = |detail| Error::Transport { detail };
        let Some(record) = envlock::read(&self.home, store).map_err(stored)? else {
            return Ok(None);
        };
        if !record.scoped || record.daemon == std::process::id() {
            return Ok(None);
        }
        let done = self.env_restore(device, store).await?;
        Ok(Some(format!(
            "env: a replay that ended left {} pinned; {}",
            said(&record.pins),
            done["line"].as_str().unwrap_or_default()
        )))
    }

    async fn env_status(
        &mut self,
        device: &std::sync::Arc<dyn Device>,
        store: &str,
    ) -> Result<Value, Error> {
        let stored = |detail| Error::Transport { detail };
        match envlock::read(&self.home, store).map_err(stored)? {
            Some(r) => {
                let demo = if r.demo { ", demo=on" } else { "" };
                Ok(json!({
                    "state": "pinned",
                    "pins": listed(&r.pins),
                    "demo": r.demo,
                    "line": format!(
                        "env pinned since {}: {}{demo} · `phonedriver env restore` puts it back",
                        super::demo::when(r.on_at_ms),
                        said(&r.pins)
                    ),
                }))
            }
            None => {
                let keys = env::KEYS.iter().map(|k| k.to_string()).collect();
                let now = device.env(&EnvStep::Read(keys)).await?;
                let now: Vec<String> = now
                    .iter()
                    .map(|(k, v)| format!("{k}={}", env::shown(v)))
                    .collect();
                Ok(json!({
                    "state": "free",
                    "line": format!("env: nothing pinned · now {}", now.join(", ")),
                }))
            }
        }
    }

    async fn env_set(
        &mut self,
        device: &std::sync::Arc<dyn Device>,
        store: &str,
        p: EnvParams,
    ) -> Result<Value, Error> {
        let stored = |detail| Error::Transport { detail };
        let refused = |detail: String| Error::Refused { detail };
        if self.physical() {
            return Err(Error::Unsupported {
                op: Op::Env,
                reason: "env pins an emulator or a Simulator only: a phone's language, clock and theme are its owner's",
            });
        }
        if self.scope.is_some() {
            return Err(refused(
                "env is refused under an app scope: it changes what every app shows".into(),
            ));
        }
        if p.values.is_empty() {
            return Err(refused(format!(
                "env set needs values, such as {}",
                env::WORDS
            )));
        }
        let mut wants: Vec<(String, String)> = Vec::new();
        let mut demo = None;
        for (key, value) in &p.values {
            let (key, value) = env::parse(&format!("{key}={value}")).map_err(refused)?;
            if key == env::DEMO {
                demo = Some(value == "on");
            } else {
                wants.push((key, value));
            }
        }
        let mut record = envlock::read(&self.home, store).map_err(stored)?;
        if let Some(r) = &record
            && (p.scoped || r.scoped)
        {
            return Err(refused(format!(
                "env is pinned already ({}); `phonedriver env restore` puts it back first, or replay with `--no-env`",
                said(&r.pins)
            )));
        }
        let mut record = record.take().unwrap_or(Record {
            device: self.id.clone(),
            on_at_ms: chrono::Utc::now().timestamp_millis(),
            pins: Vec::new(),
            demo: false,
            scoped: p.scoped,
            daemon: std::process::id(),
        });
        let mut added: Vec<Pin> = Vec::new();
        if !wants.is_empty() {
            let asked = wants
                .iter()
                .map(|(k, v)| (k.clone(), Some(v.clone())))
                .collect();
            device.env(&EnvStep::Check(asked)).await?;
            let keys = wants.iter().map(|(k, _)| k.clone()).collect();
            let now = device.env(&EnvStep::Read(keys)).await?;
            for (key, value) in &wants {
                match record.pins.iter_mut().find(|p| &p.key == key) {
                    Some(pin) => pin.set = value.clone(),
                    None => {
                        let was = now
                            .iter()
                            .find(|(k, _)| k == key)
                            .and_then(|(_, v)| v.clone());
                        let pin = Pin {
                            key: key.clone(),
                            was,
                            set: value.clone(),
                        };
                        added.push(pin.clone());
                        record.pins.push(pin);
                    }
                }
            }
            envlock::write(&self.home, store, Some(&record)).map_err(stored)?;
            let writes: Vec<(String, Option<String>)> = wants
                .iter()
                .map(|(k, v)| (k.clone(), Some(v.clone())))
                .collect();
            let after = match written(device, &writes).await {
                Ok(after) => after,
                Err(e) => {
                    self.env_unpin(device, store, &mut record, &added).await;
                    return Err(e);
                }
            };
            for (key, want) in &wants {
                if !kept(key, &Some(want.clone()), &after) {
                    let got = after
                        .iter()
                        .find(|(k, _)| k == key)
                        .map_or("default", |(_, v)| env::shown(v))
                        .to_string();
                    self.env_unpin(device, store, &mut record, &added).await;
                    return Err(refused(format!(
                        "{key}={want}: the device says {got} after the write; nothing from this call is pinned"
                    )));
                }
            }
        }
        let dressed = match demo {
            Some(true) if dressing::read(&self.home, store).map_err(stored)?.is_none() => {
                Some(true)
            }
            Some(false) if record.demo => Some(false),
            _ => None,
        };
        if let Some(on) = dressed {
            self.env_dress(device, store, &mut record, on).await?;
        }
        envlock::write(&self.home, store, Some(&record)).map_err(stored)?;
        let mut parts: Vec<String> = added
            .iter()
            .chain(
                record
                    .pins
                    .iter()
                    .filter(|p| !added.iter().any(|a| a.key == p.key)),
            )
            .filter(|p| wants.iter().any(|(k, _)| k == &p.key))
            .map(|p| format!("{}={} (was {})", p.key, p.set, env::shown(&p.was)))
            .collect();
        match dressed {
            Some(true) => parts.push("demo=on".into()),
            Some(false) => parts.push("demo=off".into()),
            None => {}
        }
        let note = bar_note(&wants, self.id.starts_with("sim:"));
        Ok(json!({
            "state": "pinned",
            "pins": listed(&record.pins),
            "demo": record.demo,
            "line": format!("ok pinned {}{note} · `phonedriver env restore` puts it back", parts.join(", ")),
        }))
    }

    /// Turns the demo dressing on or off under `record`'s pins. The dressing takes the status bar over, so a pin
    /// that lives there is taken off it first and put on again. Once the dressing is off, what a restore puts back
    /// is what the bar then holds, not the dressing it was read under.
    async fn env_dress(
        &mut self,
        device: &std::sync::Arc<dyn Device>,
        store: &str,
        record: &mut Record,
        on: bool,
    ) -> Result<(), Error> {
        let stored = |detail| Error::Transport { detail };
        let simulator = self.id.starts_with("sim:");
        let held: Vec<Pin> = record
            .pins
            .iter()
            .filter(|p| env::on_status_bar(&p.key, simulator))
            .cloned()
            .collect();
        let sets: Vec<(String, Option<String>)> = held
            .iter()
            .map(|p| (p.key.clone(), Some(p.set.clone())))
            .collect();
        if on && !held.is_empty() {
            written(device, &back(&held)).await?;
        }
        let action = if on { DemoAction::On } else { DemoAction::Off };
        let turned = Box::pin(self.demo_turn(DemoParams {
            action: Some(action),
        }))
        .await;
        if let Err(e) = turned {
            if on && !sets.is_empty() {
                let _ = written(device, &sets).await;
            }
            return Err(e);
        }
        record.demo = on;
        if held.is_empty() {
            return Ok(());
        }
        if !on {
            let keys = held.iter().map(|p| p.key.clone()).collect();
            let now = device.env(&EnvStep::Read(keys)).await?;
            for pin in &mut record.pins {
                if let Some((_, value)) = now.iter().find(|(k, _)| k == &pin.key) {
                    pin.was = value.clone();
                }
            }
        }
        envlock::write(&self.home, store, Some(record)).map_err(stored)?;
        let after = written(device, &sets).await?;
        match sets.iter().find(|(k, w)| !kept(k, w, &after)) {
            Some((key, want)) => Err(Error::Transport {
                detail: format!(
                    "env: {key}={} did not come back after `demo {}`; `phonedriver env restore` puts everything back",
                    env::shown(want),
                    if on { "on" } else { "off" }
                ),
            }),
            None => Ok(()),
        }
    }

    /// The pins `env` holds on the status bar, which the `demo` verb would dress over or take off. They are taken
    /// from the record, not the device: a Simulator lists an instant as the clock it shows.
    pub(super) fn env_bar_pins(&self, store: &str) -> Result<Option<String>, Error> {
        let stored = |detail| Error::Transport { detail };
        let simulator = self.id.starts_with("sim:");
        let Some(record) = envlock::read(&self.home, store).map_err(stored)? else {
            return Ok(None);
        };
        let held: Vec<String> = record
            .pins
            .iter()
            .filter(|p| env::on_status_bar(&p.key, simulator))
            .map(|p| format!("{}={}", p.key, p.set))
            .collect();
        Ok((!held.is_empty()).then(|| held.join(", ")))
    }

    async fn env_unpin(
        &mut self,
        device: &std::sync::Arc<dyn Device>,
        store: &str,
        record: &mut Record,
        added: &[Pin],
    ) {
        if !added.is_empty() {
            let _ = device.env(&EnvStep::Put(back(added))).await;
        }
        record
            .pins
            .retain(|p| !added.iter().any(|a| a.key == p.key));
        let rest = (!record.pins.is_empty() || record.demo).then_some(&*record);
        let _ = envlock::write(&self.home, store, rest);
    }

    pub(super) async fn env_restore(
        &mut self,
        device: &std::sync::Arc<dyn Device>,
        store: &str,
    ) -> Result<Value, Error> {
        let stored = |detail| Error::Transport { detail };
        let Some(mut record) = envlock::read(&self.home, store).map_err(stored)? else {
            return Ok(
                json!({"state": "free", "line": "env: nothing pinned; nothing to put back"}),
            );
        };
        let mut parts: Vec<String> = Vec::new();
        let mut failed: Vec<String> = Vec::new();
        if !record.pins.is_empty() {
            let after = written(device, &back(&record.pins)).await?;
            record.pins.retain(|p| {
                if kept(&p.key, &p.was, &after) {
                    parts.push(format!("{}={}", p.key, env::shown(&p.was)));
                    false
                } else {
                    failed.push(format!(
                        "{}: the device did not take {} back",
                        p.key,
                        env::shown(&p.was)
                    ));
                    true
                }
            });
        }
        if record.demo && dressing::read(&self.home, store).map_err(stored)?.is_some() {
            Box::pin(self.demo_turn(DemoParams {
                action: Some(DemoAction::Off),
            }))
            .await?;
            parts.push("demo=off".into());
        }
        if failed.is_empty() {
            envlock::write(&self.home, store, None).map_err(stored)?;
            Ok(json!({"state": "free", "line": format!("ok put back {}", parts.join(", "))}))
        } else {
            record.demo = false;
            envlock::write(&self.home, store, Some(&record)).map_err(stored)?;
            Err(Error::Transport {
                detail: format!(
                    "env: {}; those stay pinned, and `phonedriver env restore` tries again",
                    failed.join("; ")
                ),
            })
        }
    }
}
