//! Crashes and unanswering apps a device pushed, said in the reply of the call they happened in, or else of the next
//! action on that app (decision D682).

use std::future::Future;

use phonedriver_core::fault::{Faults, Kind};

use super::*;

/// How long a fault no reply could say stays worth saying.
const UNSAID: Duration = Duration::from_secs(60);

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

    /// What was pushed of `app` that no reply has said: its newest crash, else that it stopped answering. Everything
    /// heard by now counts as said, whatever its app.
    pub(super) fn unsaid_fault(&mut self, app: Option<&str>, began: Instant) -> Option<Crashed> {
        let now = Instant::now();
        let said = self.faults_said.replace(now);
        let faults = self.faults()?;
        let faults = faults.borrow();
        let app = AppId(app?.to_string());
        let kept = now.checked_sub(UNSAID).unwrap_or(began);
        let after = said.map_or(kept, |s| s.max(kept));
        let newest = |kind| faults.of(&app, after).rfind(|f| f.kind == kind);
        let fault = newest(Kind::Crashed).or_else(|| newest(Kind::NotResponding))?;
        Some(Crashed {
            app: app.0.clone(),
            not_responding: fault.kind == Kind::NotResponding,
            earlier: fault.at < began,
            what: fault.what.clone(),
        })
    }

    /// The crash a read of `app`'s log names, unless a reply has named that very one: the read reaches
    /// `CRASH_MARGIN` back before its call, so the call after a crash finds it again.
    pub(super) fn unsaid_crash(&mut self, app: &str, read: LogReply) -> Option<String> {
        let crash = read.crash?;
        match read.pid {
            Some(pid) if !self.crashes_said.insert((app.to_string(), pid)) => None,
            _ => Some(crash),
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
        if let Some(pushed) = self.unsaid_fault(Some(app), began) {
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
