//! `camera`: what an Android emulator's camera shows (decision D480).

use base64::Engine;
use phonedriver_core::device::ShellRequest;

use super::*;
use crate::camera;
use crate::wire::CameraParams;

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
