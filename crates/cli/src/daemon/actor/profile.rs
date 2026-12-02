//! The Android user profile of a lane (decision D615): made only when asked, and removed with the lease that holds
//! the lane.

use phonedriver_core::device::{AppId, lane_of};
use phonedriver_core::error::Error;
use serde_json::{Value, json};

use super::Actor;
use crate::wire::{ProfileAction, ProfileParams};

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
                let (profile, made) = device.profile_new(&apps).await?;
                self.forget_apps();
                let apps: Vec<&str> = apps.iter().map(|a| a.0.as_str()).collect();
                json!({"device": self.id, "user": profile.user, "name": profile.name, "made": made, "apps": apps})
            }
            ProfileAction::Rm => {
                let removed = device.profile_remove().await?;
                self.forget_apps();
                json!({"device": self.id, "removed": removed.map(|r| r.user)})
            }
        };
        self.publish();
        Ok(reply)
    }

    /// Removes the live lane's profile, if it has one, and says so in `reply`: `profiles_removed`, or
    /// `profiles_left` with the reason when the device would not.
    pub(super) async fn end_profile(&self, reply: &mut Value) {
        let Some(device) = self.live.as_ref().map(|l| l.device.clone()) else {
            return;
        };
        let Some(profile) = device.profile() else {
            return;
        };
        let (field, entry) = match device.profile_remove().await {
            Ok(_) => (
                "profiles_removed",
                json!({"device": self.id, "user": profile.user}),
            ),
            Err(e) => {
                eprintln!(
                    "Android user {} of {} could not be removed and is still on the device: {e}",
                    profile.user, self.id
                );
                (
                    "profiles_left",
                    json!({"device": self.id, "user": profile.user, "error": e.to_string()}),
                )
            }
        };
        reply[field] = json!([entry]);
        self.publish();
    }
}
