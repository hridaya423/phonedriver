//! The Android user profile of a lane (decision D615): made only when asked, and removed with the lease that holds
//! the lane.

use phonedriver_core::device::{AppId, Device, DisplayMode, Profile, lane_of};
use phonedriver_core::error::Error;
use serde_json::{Value, json};

use super::Actor;
use crate::wire::{ProfileAction, ProfileParams};

/// A lane's Android user as the actor last saw it, and the session whose lease the lane was then.
pub(super) struct Kept {
    profile: Profile,
    holder: Option<String>,
}

impl Actor {
    pub(super) async fn profile(&mut self, p: ProfileParams) -> Result<Value, Error> {
        let device = self.device()?;
        let reply = match p.action {
            ProfileAction::New => {
                let (base, lane) = lane_of(&self.id);
                if lane.is_none() {
                    let base = base.split_once(':').map_or(base, |(_, serial)| serial);
                    return Err(Error::Refused {
                        detail: format!(
                            "a profile goes on a lane, a hidden display of its own: name one, such as `--device {base}+b`"
                        ),
                    });
                }
                if self.physical() && !p.on_phone {
                    return Err(Error::Refused {
                        detail: "this is a physical phone: a profile is a second Android user on it, with its own apps and data, so nothing was changed. If its owner wants one, add `--on-phone`; profiles are not proven on a physical phone".into(),
                    });
                }
                let apps: Vec<AppId> = p.apps.into_iter().map(AppId).collect();
                self.making_profile = true;
                self.publish();
                let made = device.profile_new(&apps).await;
                self.making_profile = false;
                let (profile, made) = made?;
                self.keep_the_profile_of(&*device);
                self.forget_apps();
                let apps: Vec<&str> = apps.iter().map(|a| a.0.as_str()).collect();
                json!({"device": self.id, "user": profile.user, "name": profile.name, "managed": profile.managed, "made": made, "apps": apps})
            }
            ProfileAction::Rm => {
                let removed = device.profile_remove().await?;
                self.keep_the_profile_of(&*device);
                self.forget_apps();
                json!({"device": self.id, "removed": removed.map(|r| r.user)})
            }
        };
        self.publish();
        Ok(reply)
    }

    /// Removes the lane's profile, if it has one, and says so in `reply`: `profiles_removed`, or `profiles_left`
    /// with the reason when the device would not. A lane whose lease lapsed or whose connection dropped is
    /// connected again for it.
    pub(super) async fn end_profile(&mut self, reply: &mut Value) {
        let reconnected = self.live.is_none();
        let Some(last_seen) = self.kept.as_ref().map(|k| k.profile.user) else {
            return;
        };
        let removed = async {
            self.ensure_live(self.live.as_ref().map_or(DisplayMode::Main, |l| l.display))
                .await?;
            self.device()?.profile_remove().await
        }
        .await;
        let (field, entry) = match removed {
            Ok(gone) => {
                self.kept = None;
                match gone {
                    Some(p) => (
                        Some("profiles_removed"),
                        json!({"device": self.id, "user": p.user}),
                    ),
                    None => (None, Value::Null),
                }
            }
            Err(e) => {
                eprintln!(
                    "Android user {last_seen} of {} could not be removed and is still on the device: {e}",
                    self.id
                );
                (
                    Some("profiles_left"),
                    json!({"device": self.id, "user": last_seen, "error": e.to_string()}),
                )
            }
        };
        if reconnected {
            self.forget_the_agent();
            self.live = None;
            self.forget_apps();
        }
        if let Some(field) = field {
            reply[field] = json!([entry]);
        }
        self.publish();
    }

    pub(super) fn keep_the_profile_of(&mut self, device: &dyn Device) {
        let holder = self.kept.take().and_then(|k| k.holder);
        self.kept = device.profile().map(|profile| Kept { profile, holder });
    }

    pub(super) fn note_who_holds_the_profile(&mut self) {
        if let (Some(kept), Some(lease)) = (&mut self.kept, &self.lease)
            && !lease.viewer
        {
            kept.holder = Some(lease.session.clone());
        }
    }

    pub(super) fn kept_for(&self, session: &str) -> bool {
        self.kept
            .as_ref()
            .is_some_and(|k| k.holder.as_deref() == Some(session))
    }
}
