//! `checkpoint save` and `rewind`: one app's data put aside and put back (decision D160).

use super::*;
use crate::daemon::checkpoints::{self, Meta};
use crate::wire::CheckpointParams;

impl Actor {
    pub(super) async fn checkpoint(
        &mut self,
        s: &mut Session,
        p: CheckpointParams,
    ) -> Result<Value, Error> {
        let name = p.name.clone().ok_or_else(|| Error::Refused {
            detail: format!("checkpoint {} needs a name", p.action),
        })?;
        checkpoints::valid(&name)?;
        match p.action.as_str() {
            "save" => self.save_app_data(s, &name, p.app).await,
            "rewind" => self.rewind_app_data(s, &name).await,
            other => Err(Error::Refused {
                detail: format!("checkpoint action {other} is not save, rewind, list or rm"),
            }),
        }
    }

    /// An app whose data is read or replaced: on a phone only one phonedriver installed.
    async fn app_for_data(&mut self, query: &str, what: &str) -> Result<App, Error> {
        let device = self.device()?;
        let app = self.app_named(&*device, query).await?;
        if self.physical() && !self.installed_by_us(&*device, &app.id).await? {
            return Err(Error::Refused {
                detail: format!(
                    concat!(
                        "{}: phonedriver did not install this app on this physical device, or it was installed again since, so it will not save or replace its data",
                        own_app_hint!()
                    ),
                    what
                ),
            });
        }
        Ok(app)
    }

    async fn save_app_data(
        &mut self,
        s: &mut Session,
        name: &str,
        asked: Option<String>,
    ) -> Result<Value, Error> {
        let device = self.device()?;
        let query = match asked {
            Some(app) => app,
            None => device
                .foreground()
                .await?
                .map(|front| front.0)
                .ok_or_else(|| Error::Refused {
                    detail: "no app is in front to save; name one with `app`".into(),
                })?,
        };
        let app = self.app_for_data(&query, "checkpoint").await?;
        let began = Instant::now();
        let _ = device.app_op(AppOp::Stop, &app.id).await;
        let staged = checkpoints::staging(&self.home, &self.id, name);
        let _ = std::fs::remove_dir_all(&staged);
        std::fs::create_dir_all(staged.join("data")).map_err(|e| Error::Transport {
            detail: format!("cannot make {}: {e}", staged.display()),
        })?;
        let saved = device.app_data_save(&app.id, &staged.join("data")).await;
        let bytes = match saved {
            Ok(bytes) => bytes,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staged);
                let _ = device.launch(&app.id, false).await;
                return Err(e);
            }
        };
        checkpoints::commit(
            &self.home,
            &self.id,
            &Meta {
                name: name.into(),
                kind: "app".into(),
                app: Some(app.id.0.clone()),
                app_name: Some(app.name.clone()),
                at_ms: checkpoints::now_ms(),
                bytes,
            },
        )?;
        let started = device.launch(&app.id, false).await.is_ok();
        s.set_last(None);
        let again = if started {
            " · the app was started again"
        } else {
            " · the app could not be started again"
        };
        Ok(json!({
            "ok": true,
            "kind": "app",
            "bytes": bytes,
            "ms": began.elapsed().as_millis() as u64,
            "summary": format!(
                "checkpoint \"{name}\" · {}'s data, {} · {}{again}",
                app.name,
                checkpoints::size(bytes),
                checkpoints::seconds(began.elapsed())
            ),
        }))
    }

    async fn rewind_app_data(&mut self, s: &mut Session, name: &str) -> Result<Value, Error> {
        let meta = match checkpoints::read(&self.home, &self.id, name) {
            Some(meta) => meta,
            None => {
                let saved: Vec<String> = checkpoints::list(&self.home, &self.id)
                    .into_iter()
                    .map(|m| m.name)
                    .collect();
                return Err(Error::Refused {
                    detail: if saved.is_empty() {
                        format!(
                            "no checkpoint named \"{name}\" on {}; none is saved",
                            self.id
                        )
                    } else {
                        format!(
                            "no checkpoint named \"{name}\" on {}; saved: {}",
                            self.id,
                            saved.join(", ")
                        )
                    },
                });
            }
        };
        let id = meta.app.clone().ok_or_else(|| Error::Refused {
            detail: format!("the checkpoint \"{name}\" holds no app's data"),
        })?;
        let app = self.app_for_data(&id, "rewind").await?;
        let device = self.device()?;
        let began = Instant::now();
        let _ = device.app_op(AppOp::Stop, &app.id).await;
        device
            .app_data_restore(&app.id, &checkpoints::data(&self.home, &self.id, name))
            .await?;
        s.set_last(None);
        let launch: ActParams = serde_json::from_value(json!({
            "action": {"kind": "launch", "app": app.id.0, "restart": true}
        }))
        .map_err(|e| Error::Transport {
            detail: e.to_string(),
        })?;
        let mut done = self.act(s, launch).await?;
        done.summary = format!(
            "rewound {}'s data to \"{name}\" (saved {}, {}) · {}",
            app.name,
            checkpoints::age(meta.at_ms),
            checkpoints::size(meta.bytes),
            checkpoints::seconds(began.elapsed())
        );
        Ok(to_value(done))
    }
}
