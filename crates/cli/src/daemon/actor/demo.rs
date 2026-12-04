use phonedriver_core::demo::{Before, DemoStep};
use phonedriver_core::error::Error;
use serde_json::{Value, json};

use super::Actor;
use crate::daemon::dressing::{self, Dressing};
use crate::wire::{DemoAction, DemoParams};

pub fn when(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| ms.to_string())
}

fn put_back(was: &[Before]) -> String {
    was.iter()
        .map(|b| match &b.was {
            Some(v) => format!("{} back to {v}", b.key),
            None => format!("{} removed", b.key),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

impl Actor {
    /// The `demo` verb. It is refused where it would change a status bar `env` holds pins on: `demo on` would take
    /// them for someone else's dressing, and `demo off` would take them off with its own.
    pub(super) async fn demo(&mut self, p: DemoParams) -> Result<Value, Error> {
        if let Some(action) = &p.action {
            let device = self.device()?;
            let store = self.ledger_key(device.as_ref()).await?;
            let stored = |detail| Error::Transport { detail };
            let on = matches!(action, DemoAction::On);
            if on
                != dressing::read(&self.home, &store)
                    .map_err(stored)?
                    .is_some()
                && let Some(pinned) = self.env_bar_pins(&store)?
            {
                let detail = match on {
                    true => format!(
                        "demo on: env pins {pinned} on the status bar; `phonedriver env set demo=on` dresses it under those pins, or `phonedriver env restore` first"
                    ),
                    false => format!(
                        "demo off: env pins {pinned} on the status bar, which would come off with the dressing; `phonedriver env restore` first, or `phonedriver env set demo=off` where `env` dressed it"
                    ),
                };
                return Err(Error::Refused { detail });
            }
        }
        self.demo_turn(p).await
    }

    pub(super) async fn demo_turn(&mut self, p: DemoParams) -> Result<Value, Error> {
        let device = self.device()?;
        let store = self.ledger_key(device.as_ref()).await?;
        let stored = |detail| Error::Transport { detail };
        let kept = dressing::read(&self.home, &store).map_err(stored)?;
        let on = |k: &Dressing, line: String| json!({"state": "on", "since_ms": k.on_at_ms, "line": line});
        match (p.action, kept) {
            (None, None) => Ok(json!({"state": "off", "line": "demo is off"})),
            (None, Some(k)) if self.dressed_here => {
                Ok(on(&k, format!("demo is on since {}", when(k.on_at_ms))))
            }
            (None, Some(k)) => Ok(on(
                &k,
                format!(
                    "demo dressing is still on from {}, left by an earlier daemon; `phonedriver demo off` puts it back",
                    when(k.on_at_ms)
                ),
            )),
            (Some(DemoAction::On), Some(k)) => Ok(on(
                &k,
                format!(
                    "demo is on already since {}; nothing changed",
                    when(k.on_at_ms)
                ),
            )),
            (Some(DemoAction::Off), None) => {
                Ok(json!({"state": "off", "line": "demo is off; nothing to put back"}))
            }
            (Some(DemoAction::On), None) => {
                let was = device.demo(&DemoStep::Read).await?;
                let dressing = Dressing {
                    device: self.id.clone(),
                    on_at_ms: chrono::Utc::now().timestamp_millis(),
                    was,
                };
                dressing::write(&self.home, &store, Some(&dressing)).map_err(stored)?;
                let parts = match device.demo(&DemoStep::On).await {
                    Ok(parts) => parts,
                    Err(e) => {
                        if device
                            .demo(&DemoStep::Off {
                                was: dressing.was.clone(),
                            })
                            .await
                            .is_ok()
                        {
                            dressing::write(&self.home, &store, None).map_err(stored)?;
                        }
                        return Err(e);
                    }
                };
                let kept_clock = parts
                    .iter()
                    .any(|p| p.key == phonedriver_core::demo::PART_CLOCK);
                self.dressed_here = true;
                let shown = if kept_clock {
                    "demo on: battery full, full signal, no notification icons; this status bar keeps its own clock, so the time stays real"
                } else {
                    "demo on: 9:41, battery full, full signal, no notification icons"
                };
                Ok(on(
                    &dressing,
                    format!("{shown}. `phonedriver demo off` puts it back"),
                ))
            }
            (Some(DemoAction::Off), Some(k)) => {
                device.demo(&DemoStep::Off { was: k.was.clone() }).await?;
                dressing::write(&self.home, &store, None).map_err(stored)?;
                self.dressed_here = false;
                Ok(json!({"state": "off", "line": format!("demo off: {}", put_back(&k.was))}))
            }
        }
    }
}
