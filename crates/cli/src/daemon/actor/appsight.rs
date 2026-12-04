//! What an app keeps on disk, its battery cost and its routes, read from the device on request (decisions D449 to
//! D464).

use phonedriver_core::drain::{self, Counted, Window};
use phonedriver_core::routes::{self, Input};
use phonedriver_core::storage;

use super::*;

impl Actor {
    /// The app a call names, or the one in front.
    async fn named_or_front(
        &mut self,
        s: &mut Session,
        name: Option<String>,
        op: Op,
    ) -> Result<AppId, Error> {
        let device = self.device()?;
        match name {
            Some(name) => Ok(self.app_named(&*device, &name).await?.id),
            None => {
                let now = self.fresh(s).await?;
                let front = now.header.app.as_ref().map(|a| a.id.clone());
                front.map(AppId).ok_or(Error::Unsupported {
                    op,
                    reason: "no app is in front; name one",
                })
            }
        }
    }

    /// `storage --begin` keeps what the app has on disk now; `storage` says what changed since (decision D453).
    pub(super) async fn storage(
        &mut self,
        s: &mut Session,
        p: crate::wire::StorageParams,
    ) -> Result<Value, Error> {
        let kept = |app: &str| json!({"app": app, "begun": false});
        if p.begin
            && p.if_none
            && p.app.is_none()
            && let Some((began, _)) = &s.storage
        {
            return Ok(kept(began));
        }
        let app = self.named_or_front(s, p.app, Op::Storage).await?;
        if p.begin
            && p.if_none
            && let Some((began, _)) = &s.storage
        {
            if *began == app.0 {
                return Ok(kept(&app.0));
            }
            return Err(Error::Refused {
                detail: format!(
                    "the session already holds a storage baseline for {began}, not {}: finish that check or run `storage {} --begin` first",
                    app.0, app.0
                ),
            });
        }
        let device = self.device()?;
        let now = device.storage(&app).await?;
        if p.begin {
            let counts = json!({
                "app": app.0,
                "begun": true,
                "preferences": now.preferences.values().map(|f| f.len()).sum::<usize>(),
                "files": now.files.len(),
                "tables": now.tables.len(),
                "unread_databases": now.unread_databases,
            });
            s.storage = Some((app.0, now));
            return Ok(counts);
        }
        let Some((began, before)) = s.storage.as_ref() else {
            return Err(Error::Refused {
                detail: format!(
                    "no baseline for {}: run `phonedriver storage {} --begin` before the action, then `storage` again",
                    app.0, app.0
                ),
            });
        };
        if *began != app.0 {
            return Err(Error::Refused {
                detail: format!(
                    "the baseline is of {began}, not {}: run `storage --begin` for it first",
                    app.0
                ),
            });
        }
        Ok(json!({
            "app": app.0,
            "changes": storage::diff(before, &now),
            "unread_databases": now.unread_databases,
        }))
    }

    /// `drain --begin` keeps the app's counters; `drain` says what it cost since, or, with no baseline or with
    /// `idle_s`, sends the app home for that long and says what it cost there (decision D450).
    pub(super) async fn drain(
        &mut self,
        s: &mut Session,
        p: crate::wire::DrainParams,
    ) -> Result<Value, Error> {
        let app = self.named_or_front(s, p.app, Op::Drain).await?;
        let device = self.device()?;
        let before = device.drain(&app).await?;
        if p.begin {
            let held = before
                .locks_unread
                .is_none()
                .then_some(before.wake_locks.len());
            let mut begun = json!({"app": app.0, "begun": true, "wake_locks": held});
            match before.counted {
                Counted::User(uid) => begun["uid"] = json!(uid),
                Counted::Process(pid) => begun["pid"] = json!(pid),
            }
            s.drain = Some((app.0.clone(), before.clone()));
            return Ok(begun);
        }
        match (&s.drain, p.idle_s) {
            (Some((began, base)), None) => {
                if *began != app.0 {
                    return Err(Error::Refused {
                        detail: format!(
                            "the baseline is of {began}, not {}: run `drain --begin` for it first",
                            app.0
                        ),
                    });
                }
                let report = drain::report(&app.0, Window::SinceBaseline, base, &before);
                Ok(report.to_value())
            }
            (_, idle) => {
                let idle = Duration::from_secs(idle.unwrap_or(IDLE_S).min(MAX_IDLE_S));
                device.button(Button::Home).await?;
                crate::daemon::progress::say(format!(
                    "{} is in the background; reading its counters again in {} s",
                    app.0,
                    idle.as_secs()
                ));
                let until = Instant::now() + idle;
                while Instant::now() < until && !crate::daemon::progress::client_gone() {
                    tokio::time::sleep(HANG_UP_LOOK.min(until - Instant::now())).await;
                }
                if crate::daemon::progress::client_gone() {
                    let _ = device.launch(&app, false).await;
                    return Err(Error::Refused {
                        detail: "the client went away, so the drain ended".into(),
                    });
                }
                let after = device.drain(&app).await?;
                let _ = device.launch(&app, false).await;
                Ok(drain::report(&app.0, Window::Background, &before, &after).to_value())
            }
        }
    }

    /// The links an app answers and the components that answer an intent filter; with `fuzz`, each link gets the
    /// fixed inputs of `routes::inputs` one at a time (decision D457). After each input the app is given
    /// `FUZZ_SETTLE`, then its crash log and its process are read, so a crash belongs to the one input before it.
    pub(super) async fn routes(
        &mut self,
        s: &mut Session,
        p: crate::wire::RoutesParams,
    ) -> Result<Value, Error> {
        let app = self.named_or_front(s, p.app, Op::Routes).await?;
        let device = self.device()?;
        let found = device.routes(&app).await?;
        let links: Vec<Value> = found
            .links
            .iter()
            .map(|l| json!({"address": l.address(), "activity": l.activity}))
            .collect();
        let entries: Vec<Value> = found
            .exported
            .iter()
            .map(|e| json!({"kind": e.component.word(), "name": e.name, "answers": e.answers}))
            .collect();
        if !p.fuzz {
            return Ok(json!({"app": app.0, "links": links, "entries": entries}));
        }
        let began = Instant::now();
        let mut crashes: Vec<(String, Input, String)> = Vec::new();
        let mut sent = 0usize;
        let mut unsent = 0usize;
        let mut cut = false;
        let late = device.crash_report_delay();
        let mut never_came = late.is_zero();
        'links: for link in &found.links {
            let mut waited = false;
            for input in routes::inputs(link) {
                if crate::daemon::progress::client_gone() {
                    return Err(Error::Refused {
                        detail: format!(
                            "the client went away; the fuzzer stopped after {sent} inputs"
                        ),
                    });
                }
                if sent + unsent >= MAX_FUZZ_INPUTS {
                    cut = true;
                    break 'links;
                }
                let at = Instant::now();
                match device.open_url(&Url(input.url.clone()), Some(&app)).await {
                    // Observed on a Simulator: its runner refuses an address with a bad percent escape.
                    Err(Error::Refused { .. }) => {
                        unsent += 1;
                        continue;
                    }
                    other => other?,
                };
                sent += 1;
                tokio::time::sleep(FUZZ_SETTLE).await;
                let mut crash = crash_since(&*device, &app, at).await;
                let gone = device.running(&app).await.ok().flatten() == Some(false);
                if crash.is_none() && gone && !waited && !never_came {
                    waited = true;
                    crate::daemon::progress::say(format!(
                        "{} ended; waiting up to {} s for its crash report",
                        app.0,
                        late.as_secs()
                    ));
                    while crash.is_none()
                        && at.elapsed() < late
                        && !crate::daemon::progress::client_gone()
                    {
                        tokio::time::sleep(LATE_REPORT_LOOK).await;
                        crash = crash_since(&*device, &app, at).await;
                    }
                    never_came = crash.is_none();
                }
                let said = match (crash, gone) {
                    (Some(text), _) => Some(routes::exception_line(&text)),
                    (None, true) => {
                        Some("the app's process ended and no crash was logged".to_string())
                    }
                    (None, false) => None,
                };
                if let Some(said) = said {
                    crashes.push((link.address(), input, said));
                    // Observed on an API 37 emulator: after a second crash within a minute Android treats the app as
                    // looping and starts it no more for the inputs that follow, until it is stopped.
                    let _ = device.app_op(AppOp::Stop, &app).await;
                    device.launch(&app, true).await?;
                    tokio::time::sleep(FUZZ_SETTLE).await;
                }
            }
        }
        let grouped = routes::group(crashes);
        let lines: Vec<String> = grouped
            .iter()
            .map(|c| {
                let more = match c.more {
                    0 => String::new(),
                    n => format!(" (+{n} more inputs, same exception)"),
                };
                format!(
                    "crash {}: {}{more}",
                    routes::shown_url(&c.first.url),
                    c.exception
                )
            })
            .collect();
        Ok(json!({
            "app": app.0,
            "links": links.len(),
            "inputs": sent,
            "unsent": unsent,
            "seconds": began.elapsed().as_secs(),
            "crashes": lines,
            "cut": cut,
        }))
    }
}

/// The crash of `app` the device's log names since `at`, the moment an input was sent: a margin further back reached
/// the crash of the input before.
async fn crash_since(device: &dyn Device, app: &AppId, at: Instant) -> Option<String> {
    let asked = LogRequest {
        app: app.clone(),
        since: at.elapsed(),
        crashes: true,
    };
    device.logs(&asked).await.ok().and_then(|r| r.crash)
}

/// How long `drain` leaves an app in the background when it is not told.
const IDLE_S: u64 = 60;
const HANG_UP_LOOK: Duration = Duration::from_millis(100);
const MAX_IDLE_S: u64 = 600;
/// How long the fuzzer gives an app to crash after an input, and to start again after a crash. Observed on an API 37
/// emulator at a guest load of 18 to 22: a crash was logged 0.2 to 2.4 s after its intent.
const FUZZ_SETTLE: Duration = Duration::from_millis(2500);
const LATE_REPORT_LOOK: Duration = Duration::from_secs(2);
/// The inputs one `routes --fuzz` sends at most.
const MAX_FUZZ_INPUTS: usize = 300;
