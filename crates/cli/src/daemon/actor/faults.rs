//! Crashes and unanswering apps a device pushed, said in the reply of the call they happened in, or else of the next
//! action on that app (decision D682).

use std::future::Future;

use phonedriver_core::error::STOPPED_ANSWERING;
use phonedriver_core::fault::{Fault, Faults, Kind};

use super::*;

/// How long a fault no reply could say stays worth saying.
const UNSAID: Duration = Duration::from_secs(60);

fn kept(began: Instant) -> Instant {
    Instant::now().checked_sub(UNSAID).unwrap_or(began)
}

fn crashed(fault: &Fault, began: Instant) -> Crashed {
    Crashed {
        app: fault.app.0.clone(),
        not_responding: fault.kind == Kind::NotResponding,
        earlier: fault.at < began,
        what: fault.what.clone(),
    }
}

/// Why nothing more of a call is read or sent after the app it works on stopped answering: a read of it does not
/// return until the app answers.
pub(super) fn left_unread(c: &Crashed) -> Error {
    Error::Refused {
        detail: format!(
            "{} {STOPPED_ANSWERING} during this call, so nothing more of it was read or sent: {}",
            c.app, c.what
        ),
    }
}

/// Puts the fault a failed step's reply has to say into that step's error.
pub(super) fn into_error(error: &mut Value, c: &Crashed, simulator: bool) {
    if let Some(data) = error["data"].as_object_mut() {
        data.insert("fault".into(), json!(c));
        if simulator {
            data.insert("simulator".into(), json!(true));
        }
    }
}

impl Actor {
    fn faults(&self) -> Option<watch::Receiver<Faults>> {
        self.live.as_ref().and_then(|l| l.device.faults())
    }

    /// Whether what the device pushed stands for a read of its log after an action that began at `began`. Android
    /// tells the controller it holds as one app gives way to another, so an action that left its app (`stayed`
    /// false) has to have heard from it: silence there means the controller may be another tool's.
    pub(super) fn told(&self, began: Instant, stayed: bool) -> bool {
        self.faults().is_some_and(|f| {
            let f = f.borrow();
            f.covers(began - CRASH_MARGIN) && (stayed || f.proven_since(began))
        })
    }

    /// What was pushed that no reply has said of the first of `apps` that has any: its newest crash, else that it
    /// stopped answering. Asking does not say it: [`Actor::said`] does, once a reply holds it.
    pub(super) fn unsaid_fault(&self, apps: &[String], began: Instant) -> Option<Crashed> {
        let faults = self.faults()?;
        let faults = faults.borrow();
        let after = kept(began);
        apps.iter().find_map(|app| {
            let app = AppId(app.clone());
            let newest = |kind| {
                faults
                    .of(&app, after)
                    .rfind(|f| f.kind == kind && !self.faults_said.contains(f))
            };
            let fault = newest(Kind::Crashed).or_else(|| newest(Kind::NotResponding))?;
            Some(crashed(fault, began))
        })
    }

    /// The crash a read of `app`'s log names, unless a reply has named that very one: the read reaches
    /// `CRASH_MARGIN` back before its call, so the call after a crash finds it again.
    pub(super) fn unsaid_crash(&mut self, app: &str, read: LogReply) -> Option<String> {
        let crash = read.crash?;
        match read.pid {
            Some(pid) if !self.crashes_said.insert((app.to_string(), pid)) => None,
            None if !self.say_pushed(app, &crash) => None,
            _ => Some(crash),
        }
    }

    /// Marks the newest crash pushed of `app` in these words as said, for a read of the log that names no process,
    /// as one answered from what was pushed does not (decision D911). False when a reply had said it.
    fn say_pushed(&mut self, app: &str, what: &str) -> bool {
        let Some(faults) = self.faults() else {
            return true;
        };
        let newest = faults
            .borrow()
            .of(&AppId(app.to_string()), kept(Instant::now()))
            .rfind(|f| f.kind == Kind::Crashed && f.what == what)
            .cloned();
        match newest {
            Some(fault) if self.faults_said.contains(&fault) => false,
            Some(fault) => {
                self.faults_said.push(fault);
                true
            }
            None => true,
        }
    }

    /// The crash of `app`, the app the session was on, in a wait that began at `began`: what the device pushed of
    /// it, else, when the screen has `left` it, what its log holds (decision D828).
    pub(super) async fn crashed_in_wait(
        &mut self,
        app: &str,
        left: bool,
        began: Instant,
    ) -> Option<Crashed> {
        if let Some(pushed) = self.unsaid_fault(&[app.to_string()], began) {
            return Some(pushed);
        }
        if !left || self.told(began, false) {
            return None;
        }
        let asked = LogRequest {
            app: AppId(app.to_string()),
            since: began.elapsed() + CRASH_MARGIN,
            crashes: true,
        };
        let read = self.live.as_ref()?.device.clone().logs(&asked).await.ok()?;
        self.unsaid_crash(app, read)
            .map(|what| Crashed::stopped(app.to_string(), what))
    }

    /// A reply holds `c`, so no later one says it. One of the call that began at `since` also stands for what is pushed
    /// of it since then, as when the log named a crash that the device pushed too.
    pub(super) fn said(&mut self, c: &Crashed, since: Instant) {
        let Some(faults) = self.faults() else {
            return;
        };
        let after = kept(since);
        let kind = match c.not_responding {
            true => Kind::NotResponding,
            false => Kind::Crashed,
        };
        let app = AppId(c.app.clone());
        let held: Vec<Fault> = faults
            .borrow()
            .of(&app, after)
            .filter(|f| f.kind == kind && (f.what == c.what || !c.earlier && f.at >= since))
            .cloned()
            .collect();
        self.faults_said.retain(|f| f.at > after);
        self.faults_said.extend(held);
    }

    /// The faults heard of a batch's apps since it began that no step's reply has said, each with the step it belongs
    /// to: the last that had begun by then and asked after that app. Crashes first.
    pub(super) fn heard_late(
        &self,
        steps: &[(Vec<String>, Instant)],
        began: Instant,
    ) -> Vec<(usize, Crashed)> {
        let Some(faults) = self.faults() else {
            return Vec::new();
        };
        let faults = faults.borrow();
        let mut apps: Vec<&String> = steps.iter().flat_map(|(apps, _)| apps).collect();
        apps.sort();
        apps.dedup();
        let mut late: Vec<(usize, Crashed)> = apps
            .into_iter()
            .flat_map(|app| {
                let id = AppId(app.clone());
                faults
                    .of(&id, began)
                    .filter(|f| !self.faults_said.contains(f))
                    .filter_map(|f| {
                        let step = steps
                            .iter()
                            .rposition(|(apps, at)| *at <= f.at && apps.contains(app))
                            .or_else(|| steps.iter().position(|(apps, _)| apps.contains(app)))?;
                        Some((step, crashed(f, steps[step].1)))
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        late.sort_by_key(|(_, c)| c.not_responding);
        late
    }

    /// Resolves with what Android was waiting for once the device says `app` stopped answering, from now on. Never
    /// resolves for no app, or on a device that pushes nothing.
    pub(super) fn until_unanswering(
        &self,
        app: Option<&str>,
    ) -> impl Future<Output = (String, String)> + 'static {
        let watched = self.faults().zip(app.map(|a| AppId(a.to_string())));
        let from = Instant::now();
        async move {
            if let Some((mut faults, app)) = watched {
                let heard = faults
                    .wait_for(|f| f.of(&app, from).any(|f| f.kind == Kind::NotResponding))
                    .await
                    .ok()
                    .and_then(|f| {
                        f.of(&app, from)
                            .rfind(|f| f.kind == Kind::NotResponding)
                            .map(|f| f.what.clone())
                    });
                if let Some(what) = heard {
                    return (app.0, what);
                }
            }
            pending().await
        }
    }
}
