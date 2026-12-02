//! What an action cost the app: its frames and memory read before and after (decisions D445 to D448).

use phonedriver_core::perf::{Reading, Sample};

use super::*;

pub(super) enum Perf {
    Off,
    Unread,
    On { app: AppId, before: Reading },
}

impl Actor {
    /// Reads the app's frames and memory before the action and starts its frame count again. `ask` is false when no
    /// order asked for it: then nothing is read and the call costs nothing. A launch measures the app it launches.
    pub(super) async fn perf_begin(
        &mut self,
        ask: bool,
        action: Option<&Action>,
    ) -> Result<Perf, Error> {
        if !ask {
            return Ok(Perf::Off);
        }
        let device = self.device()?;
        let app = match action {
            Some(Action::Launch { app, .. }) => self.app_named(&*device, app).await?.id,
            _ => match device.foreground().await.ok().flatten() {
                Some(app) => app,
                None => return Ok(Perf::Unread),
            },
        };
        match device.perf(&app, true).await {
            Ok(before) => Ok(Perf::On { app, before }),
            Err(e @ Error::Unsupported { .. }) => Err(e),
            Err(_) => Ok(Perf::Unread),
        }
    }

    /// Reads again after the action, keeps the sample in the session's log, and adds `perf` to the reply when the
    /// action was notable.
    pub(super) async fn perf_end(
        &mut self,
        s: &mut Session,
        perf: Perf,
        mut reply: Value,
    ) -> Value {
        let measured = match perf {
            Perf::Off => return reply,
            Perf::Unread => None,
            Perf::On { app, before } => match self.device() {
                Ok(device) => {
                    let after = device
                        .perf(&app, false)
                        .await
                        .ok()
                        .filter(|r| r.frames > 0 || r.memory_kb.is_some());
                    let front = device.foreground().await.ok().flatten();
                    after.map(|after| {
                        let named = front.as_ref() != Some(&app)
                            || s.perf.last_app.as_ref().is_some_and(|last| *last != app.0);
                        Sample::new(&app.0, named, &before, &after)
                    })
                }
                Err(_) => None,
            },
        };
        let did = reply["summary"].as_str().unwrap_or_default().to_string();
        if let Some(sample) = &measured {
            reply["perf"] = sample.to_value();
        }
        s.perf.record(&did, measured);
        reply
    }

    pub(super) async fn perf_summary(&mut self, s: &Session) -> Result<Value, Error> {
        if s.perf.steps == 0 {
            let device = self.device()?;
            if let Some(app) = device.foreground().await.ok().flatten() {
                match device.perf(&app, false).await {
                    Err(e @ Error::Unsupported { .. }) => return Err(e),
                    _ => {}
                }
            }
        }
        Ok(s.perf.summary())
    }
}
