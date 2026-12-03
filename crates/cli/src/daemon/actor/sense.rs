//! One look of `watch-phone` (decision D730): reads the one thing the condition asks about and touches nothing. It
//! takes no lease, so the program a firing runs can drive the device, and it keeps no session state.

use phonedriver_core::taken;
use phonedriver_core::text::fold;

use super::*;
use crate::watchphone::{Look, SenseParams, Sensed, Sighting, Unheard};

impl Actor {
    pub(super) async fn sense(&mut self, p: SenseParams) -> Result<Value, Error> {
        if matches!(p.look, Look::Done) {
            if self.lease.is_none() && self.kept.is_none() && !self.making_profile {
                self.drop_lease();
                self.publish();
            }
            return Ok(to_value(Sensed::default()));
        }
        if self.live.is_none() {
            self.ensure_live(DisplayMode::Main).await?;
            self.publish();
        }
        let found = self.sensed(p.look).await;
        if let Err(Error::DeviceGone { .. }) = found {
            self.live = None;
        }
        Ok(to_value(found?))
    }

    async fn sensed(&mut self, look: Look) -> Result<Sensed, Error> {
        let device = self.device()?;
        let mut sensed = Sensed {
            device: self.id.clone(),
            ..Sensed::default()
        };
        match look {
            Look::Notification(wanted) => {
                let up = device.notifications().await?;
                let package = match &wanted.app {
                    Some(query) => Some(self.notice_package(&*device, query).await?),
                    None => None,
                };
                let names = self.app_names(&*device).await;
                let name = |package: &str| {
                    names
                        .get(package)
                        .map_or_else(|| package.to_string(), String::clone)
                };
                let words: Vec<String> = wanted
                    .pattern
                    .split('|')
                    .filter(|w| !fold(w).is_empty())
                    .map(String::from)
                    .collect();
                if let Some(w) = package.as_deref().and_then(|p| up.withholds(p)) {
                    return Err(Error::Refused {
                        detail: w.why(&name(&w.package)),
                    });
                }
                sensed.of = package.as_deref().map(name);
                sensed.now_ms = up.now_ms;
                sensed.withheld = up
                    .withheld
                    .iter()
                    .filter(|_| package.is_none())
                    .map(|w| Unheard {
                        app: w.package.clone(),
                        why: w.why(&name(&w.package)),
                    })
                    .collect();
                sensed.seen = up
                    .notices
                    .into_iter()
                    .filter(|n| package.as_ref().is_none_or(|p| &n.package == p))
                    .filter(|n| words.is_empty() || n.holds(&words))
                    .map(|n| Sighting {
                        app_name: name(&n.package),
                        key: n.key,
                        app: n.package,
                        title: n.title,
                        text: n.text,
                        posted_ms: n.posted_ms,
                        ongoing: n.ongoing,
                    })
                    .collect();
            }
            Look::Text(target) => {
                let tree = device.tree().await?;
                let mut unheld = Session::default();
                let rendered = self.build(&mut unheld, &tree, None);
                let found = match unheld.seek(&target, &rendered, None, true) {
                    Ok(found) => Some(found.element),
                    Err(Error::Ambiguous { .. }) => Some(None),
                    Err(_) => None,
                };
                let app = rendered.header.app.as_ref();
                sensed.seen = found
                    .map(|element| Sighting {
                        app: app.map(|a| a.id.clone()).unwrap_or_default(),
                        app_name: app.and_then(|a| a.name.clone()).unwrap_or_default(),
                        text: element
                            .and_then(|e| e.label.or(e.value).or(e.hint))
                            .or_else(|| match &target {
                                Target::Text { text, .. } => Some(text.clone()),
                                _ => None,
                            }),
                        ..Sighting::default()
                    })
                    .into_iter()
                    .collect();
            }
            Look::App(query) => {
                let app = self.app_named(&*device, &query).await?;
                let tree = device.tree().await?;
                // Observed on the API 37 emulator: asked for the app in front alone, the agent answered none for
                // 1.3 s after a launch and for most of a 2 s stay on the home screen. The tree's front window, which
                // every reply's header names, was there.
                let front = taken::front(&tree, self.screen_size()).package;
                sensed.unread = front.is_none() && tree.outside.iter().all(|o| o.package.is_none());
                if front.as_deref() == Some(app.id.0.as_str()) {
                    sensed.seen.push(Sighting {
                        app: app.id.0.clone(),
                        app_name: app.name.clone(),
                        ..Sighting::default()
                    });
                }
                sensed.of = Some(app.name);
            }
            Look::Done => {}
        }
        Ok(sensed)
    }
}
