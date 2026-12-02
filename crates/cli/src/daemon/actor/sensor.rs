//! `camera`: what an Android emulator's camera shows (decision D480), and `location`: where a device is (D485).

use base64::Engine;
use phonedriver_core::audio::{self, Listen};
use phonedriver_core::device::ShellRequest;
use phonedriver_core::sensor::{self, Fix, Posture, SensorOp};

use super::*;
use crate::camera;
use crate::wire::{CameraParams, ListenParams, LocationParams, NetworkParams, PostureParams};

const BOOT_ID: &str = "cat /proc/sys/kernel/random/boot_id";

impl Actor {
    /// The serial of this emulator, or why this device has no camera phonedriver can feed.
    fn camera_serial(&self) -> Result<String, Error> {
        let refused = |detail: &str| Error::Refused {
            detail: detail.into(),
        };
        match self.id.split_once(':') {
            Some(("android", serial)) if serial.starts_with("emulator-") => Ok(serial.to_string()),
            Some(("android", _)) => Err(refused(
                "a phone's camera is its own lens: phonedriver cannot put a picture in front of it. Use an Android emulator started by `phonedriver boot`",
            )),
            Some(("sim", _)) => Err(refused(
                "the iOS Simulator has no camera to feed. Test the screen that scans with its photo picker (`xcrun simctl addmedia <device> <image>` puts the image in Photos), or use an Android emulator started by `phonedriver boot`",
            )),
            _ => Err(refused(
                "an iPhone's camera is its own lens: phonedriver cannot put a picture in front of it. Use an Android emulator started by `phonedriver boot`",
            )),
        }
    }

    /// Writes the frame the emulator's camera reads, when this emulator was started by `phonedriver boot` and has
    /// not restarted since.
    async fn camera_feed(&self, serial: &str) -> Result<std::path::PathBuf, Error> {
        let refused = |detail: String| Error::Refused { detail };
        let marked = std::fs::read_to_string(camera::marker(&self.home, serial)).ok();
        let Some(marked) = marked else {
            return Err(refused(format!(
                "{serial} was not started by `phonedriver boot` on this computer, so its camera is not a picture phonedriver can change. Stop it and start it with `phonedriver boot <avd name>`"
            )));
        };
        let device = self.device()?;
        let now = device
            .shell(&ShellRequest {
                command: BOOT_ID.into(),
                timeout: std::time::Duration::from_secs(10),
            })
            .await?;
        if now.stdout.trim() != marked.trim() {
            return Err(refused(format!(
                "{serial} has restarted since `phonedriver boot` started it, so its camera is no longer the picture phonedriver changes. Stop it and start it again with `phonedriver boot <avd name>`"
            )));
        }
        Ok(camera::feed(&self.home, serial))
    }

    pub(super) async fn camera(
        &mut self,
        s: &mut Session,
        p: CameraParams,
    ) -> Result<Value, Error> {
        let refused = |detail: String| Error::Refused { detail };
        let serial = self.camera_serial()?;
        let asked = [p.qr.is_some(), p.image_b64.is_some(), p.clear];
        if asked.iter().filter(|a| **a).count() != 1 {
            return Err(refused(
                "camera takes one of `qr` (text), `image_b64` (a PNG) or `clear`".into(),
            ));
        }
        let (frame, shows, step) = match (&p.qr, &p.image_b64) {
            (Some(text), _) => (
                camera::qr_frame(text).map_err(refused)?,
                format!("QR \"{}\"", brief(text)),
                journal::call("camera", json!({"qr": text})),
            ),
            (_, Some(b64)) => {
                let png = base64::engine::general_purpose::STANDARD
                    .decode(b64)
                    .map_err(|e| refused(format!("the picture is not valid base64: {e}")))?;
                let mut step = journal::manual(
                    "a picture was put in front of the camera here: do it again with `camera show <file>`",
                );
                if let Some(from) = &p.from {
                    step = journal::call("camera", json!({"from_device": from}));
                }
                (
                    camera::image_frame(&png).map_err(refused)?,
                    "a picture".to_string(),
                    step,
                )
            }
            _ => (
                camera::blank(),
                "nothing".to_string(),
                journal::call("camera", json!({"clear": true})),
            ),
        };
        let feed = self.camera_feed(&serial).await?;
        std::fs::write(&feed, &frame)
            .map_err(|e| refused(format!("cannot write {}: {e}", feed.display())))?;
        s.journal.push(step);
        Ok(json!({
            "summary": format!("camera shows {shows} · an app sees it the next time it opens the camera"),
            "shows": shows,
            "bytes": frame.len(),
        }))
    }
}

impl Actor {
    pub(super) async fn location(
        &mut self,
        s: &mut Session,
        p: LocationParams,
    ) -> Result<Value, Error> {
        let refused = |detail: String| Error::Refused { detail };
        let device = self.device()?;
        let asked = [p.at.is_some(), p.route.is_some(), p.clear];
        if asked.iter().filter(|a| **a).count() != 1 {
            return Err(refused(
                "location takes one of `at` (latitude,longitude), `route` (places joined by `;`, or a GPX file's text) or `clear`".into(),
            ));
        }
        if p.clear {
            device.sensor(SensorOp::LocationClear).await?;
            s.journal
                .push(journal::call("location", json!({"clear": true})));
            return Ok(json!({"summary": "location is the device's own again"}));
        }
        if let Some(at) = p.at {
            let fix = Fix::parse(&at).map_err(refused)?;
            device.sensor(SensorOp::Location(fix)).await?;
            s.journal.push(journal::call("location", json!({"at": at})));
            return Ok(json!({
                "summary": format!("location {} · undo with `location clear`", fix.show()),
                "at": {"lat": fix.lat, "lon": fix.lon},
            }));
        }
        let route = p.route.unwrap_or_default();
        let places = sensor::route(&route).map_err(refused)?;
        let speed = p.speed.unwrap_or(WALK_SPEED);
        let (stops, meters) = sensor::walk(&places, speed).map_err(refused)?;
        let started = tokio::time::Instant::now();
        for (told, stop) in stops.iter().enumerate() {
            tokio::time::sleep_until(started + stop.at).await;
            if crate::daemon::progress::client_gone() {
                return Err(refused(format!(
                    "the client went away; the walk stopped after {told} of {} places · `location clear` undoes it",
                    stops.len()
                )));
            }
            device.sensor(SensorOp::Location(stop.fix)).await?;
        }
        let end = places[places.len() - 1];
        let took = started.elapsed().as_secs();
        let mut step = json!({"route": route});
        if p.speed.is_some() {
            step["speed"] = json!(speed);
        }
        s.journal.push(journal::call("location", step));
        Ok(json!({
            "summary": format!(
                "walked {} places, {meters:.0} m in {took} s at {speed} m/s · now at {} · undo with `location clear`",
                places.len(),
                end.show()
            ),
            "at": {"lat": end.lat, "lon": end.lon},
            "meters": meters,
            "seconds": took,
        }))
    }
}

impl Actor {
    pub(super) async fn network_call(
        &mut self,
        s: &mut Session,
        p: NetworkParams,
    ) -> Result<Value, Error> {
        let device = self.device()?;
        if p.profile.is_some() && p.clear {
            return Err(Error::Refused {
                detail: "network takes a profile or `clear`, not both".into(),
            });
        }
        if p.clear {
            device.sensor(SensorOp::NetworkClear).await?;
            s.journal
                .push(journal::call("network", json!({"clear": true})));
            return Ok(json!({"summary": "network is the device's own again"}));
        }
        let Some(name) = p.profile else {
            return Ok(to_value(device.network().await?));
        };
        let link = sensor::Link::parse(&name).map_err(|detail| Error::Refused { detail })?;
        device.sensor(SensorOp::Network(link)).await?;
        s.journal
            .push(journal::call("network", json!({"profile": link.name()})));
        Ok(json!({
            "summary": format!("network {} · undo with `network clear`", link.name()),
            "profile": link.name(),
        }))
    }
}

impl Actor {
    pub(super) async fn posture(
        &mut self,
        s: &mut Session,
        p: PostureParams,
    ) -> Result<Value, Error> {
        let posture = Posture::parse(&p.state).map_err(|detail| Error::Refused { detail })?;
        self.device()?.sensor(SensorOp::Posture(posture)).await?;
        s.journal
            .push(journal::call("posture", json!({"state": posture.name()})));
        let mut summary = format!(
            "posture {} · the hinge is at {}°",
            posture.name(),
            posture.angle()
        );
        if posture != Posture::Open {
            summary.push_str("; undo with `posture open`");
        }
        Ok(json!({"summary": summary, "state": posture.name()}))
    }
}

impl Actor {
    pub(super) async fn listen(&mut self, p: ListenParams) -> Result<Value, Error> {
        let asked = [p.seconds.is_some(), p.start, p.stop];
        if asked.iter().filter(|a| **a).count() > 1 {
            return Err(Error::Refused {
                detail: "listen takes seconds, `start` or `stop`, one of them".into(),
            });
        }
        let op = if p.start {
            Listen::Start
        } else if p.stop {
            Listen::Stop
        } else {
            let seconds = p.seconds.unwrap_or(3.0);
            if !(0.1..=30.0).contains(&seconds) {
                return Err(Error::Refused {
                    detail: "listen takes 0.1 to 30 seconds".into(),
                });
            }
            Listen::Seconds((seconds * 1000.0) as u64)
        };
        let heard = self.device()?.listen(op).await?;
        let Some(heard) = heard else {
            return Ok(json!({
                "summary": "listening · do the thing that makes the sound, then `listen stop` (a sound already playing is not heard)",
            }));
        };
        let a = audio::analyse(&heard);
        let spans: Vec<String> = a
            .sound
            .iter()
            .map(|(from, to)| format!("{from:.1}–{to:.1} s"))
            .collect();
        let tone =
            a.hz.map(|hz| format!(" · loudest {hz:.0} Hz"))
                .unwrap_or_default();
        let sound = if spans.is_empty() {
            "silence".to_string()
        } else {
            format!("sound {}", spans.join(", "))
        };
        let mut reply = json!({
            "summary": format!("heard {:.1} s · peak {:.1} dBFS{tone} · {sound}", a.seconds, a.peak_db),
            "seconds": a.seconds,
            "peak_db": a.peak_db,
            "rms_db": a.rms_db,
            "hz": a.hz,
            "sound": a.sound,
            "timeline_db": a.timeline.iter().map(|b| b.db.round()).collect::<Vec<_>>(),
        });
        if p.wav {
            reply["wav_b64"] =
                json!(base64::engine::general_purpose::STANDARD.encode(audio::wav(&heard)));
        }
        Ok(reply)
    }
}

/// How fast a walk goes when it is not told: a brisk bicycle, so that a test route of a few hundred meters takes a
/// minute and not ten.
const WALK_SPEED: f64 = 5.0;

/// The start of a text, for a reply: a QR code's text may be a token.
fn brief(text: &str) -> String {
    const SHOWN: usize = 32;
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(SHOWN).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

#[cfg(test)]
mod tests {
    use super::brief;

    #[test]
    fn a_long_text_is_cut_in_a_reply() {
        assert_eq!(
            brief("phonedriver://login/ab12"),
            "phonedriver://login/ab12"
        );
        assert_eq!(brief(&"x".repeat(40)), format!("{}…", "x".repeat(32)));
    }
}
