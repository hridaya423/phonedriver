//! A link that starts an app which was not in front, and crashes it before the reply (decision D632).

use super::*;

impl Actor {
    /// The crash of the app `link` started, when it is not the one that was in front: the app the device says took
    /// it, or on a Simulator the one installed app of the person's that claims the link's scheme.
    pub(super) async fn linked_app_crashed(
        &mut self,
        s: &Session,
        link: &str,
        front: Option<&str>,
        began: Instant,
        sent: std::time::Instant,
    ) -> Result<Option<Crashed>, Error> {
        let device = self.device()?;
        let simulator = device.info().id.starts_with("sim:");
        let on_home = s.last.as_ref().is_some_and(|last| {
            last.header
                .app
                .as_ref()
                .is_some_and(|a| a.id == SPRINGBOARD)
        });
        let app = match self.opened.take() {
            Some(app) => Some(app),
            None if simulator && on_home => claimant(&*device, link).await,
            None => None,
        };
        let Some(app) = app.filter(|a| Some(a.0.as_str()) != front && a.0 != SPRINGBOARD) else {
            return Ok(None);
        };
        let asked = LogRequest {
            app: app.clone(),
            since: began.elapsed() + CRASH_MARGIN,
            crashes: true,
        };
        let mut crash = device
            .logs(&asked)
            .await
            .ok()
            .and_then(|r| self.unsaid_crash(&app.0, r));
        // An alert on the home screen may be the system still asking about the link.
        let gone = simulator
            && on_home
            && s.last.as_ref().is_some_and(|l| l.header.alerts.is_empty())
            && crash.is_none();
        if gone && device.running(&app).await.ok().flatten() == Some(false) {
            self.why.went_home(app.0.clone(), sent);
            crash = Some(act::PROCESS_ENDED.into());
        }
        Ok(crash.map(|what| Crashed::stopped(app.0, what)))
    }
}

/// The one installed app of the person's that declares `link`'s scheme, when only one does.
async fn claimant(device: &dyn Device, link: &str) -> Option<AppId> {
    let scheme = link.split_once(':')?.0;
    let mut found = None;
    for app in device.apps().await.ok()? {
        if app.system || app.id.0 == SPRINGBOARD {
            continue;
        }
        let claims = device.routes(&app.id).await.is_ok_and(|r| {
            r.links
                .iter()
                .any(|l| l.scheme.eq_ignore_ascii_case(scheme))
        });
        if claims && found.replace(app.id).is_some() {
            return None;
        }
    }
    found
}
