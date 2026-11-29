//! The screen of a device for a watcher (decision D169): the device's own H.264 stream where it has one, and a
//! picture a second where it has none. It reads what the actor published (`Held::device`) and never asks the actor
//! for anything but the one `Attach` a person's click makes, so a watcher cannot hold up an action.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use phonedriver_core::device::{Device, ImageFormat, Quality, VideoFeed};
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc};

use super::Daemon;
use super::actor::{Call, Handle};
use phonedriver_core::device::DisplayMode;

/// A unit begins a new decode: the page must reset its decoder first.
pub const RESET: u8 = 4;
pub const KEYFRAME: u8 = 1;
pub const CONFIG: u8 = 2;
const POLL: Duration = Duration::from_millis(1000);
const KEEP_ATTACHED: Duration = Duration::from_secs(60);
const JPEG_QUALITY: Quality = Quality(60);

fn flags_of(u: &phonedriver_core::device::VideoUnit) -> u8 {
    (if u.keyframe { KEYFRAME } else { 0 }) | (if u.config { CONFIG } else { 0 })
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

impl Daemon {
    fn handle_of(&self, id: &str) -> Handle {
        self.actor(id);
        self.actors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
            .expect("the actor was just made")
    }

    /// Whether the daemon holds a connection to `id`, after asking the actor to take one when `attach` is set.
    pub(super) async fn view(
        &self,
        id: &str,
        session: &str,
        attach: bool,
    ) -> Result<bool, phonedriver_core::error::Error> {
        if attach {
            self.send(id, session, false, DisplayMode::Main, Call::Attach)
                .await?;
        }
        Ok(self.handle_of(id).held.borrow().device.is_some())
    }

    /// Sends `tx` the notifications of `id`'s screen until `tx` is closed: `video` units as the device made them, or
    /// pictures. It starts again from a keyframe when it fell behind or the connection changed.
    pub(super) async fn stream_video(
        self: Arc<Self>,
        id: String,
        session: String,
        attach: bool,
        tx: mpsc::Sender<Value>,
    ) {
        let mut held = self.handle_of(&id).held;
        let mut kept = tokio::time::interval(KEEP_ATTACHED);
        kept.tick().await;
        let mut seq = 0u64;
        loop {
            let device = held.borrow().device.clone();
            let Some(device) = device else {
                tokio::select! {
                    changed = held.changed() => if changed.is_err() { return },
                    _ = tx.closed() => return,
                    _ = kept.tick(), if attach => { let _ = self.send(&id, &session, false, DisplayMode::Main, Call::Attach).await; }
                }
                continue;
            };
            let same = |held: &tokio::sync::watch::Receiver<super::actor::Held>| {
                held.borrow()
                    .device
                    .as_ref()
                    .is_some_and(|d| Arc::ptr_eq(d, &device))
            };
            match device.video() {
                Some(feed) => {
                    let replaced = async {
                        while held.changed().await.is_ok() {
                            if !same(&held) {
                                return;
                            }
                        }
                        std::future::pending::<()>().await
                    };
                    tokio::select! {
                        open = self.feed(&id, feed, &tx, &mut seq) => if !open || tx.is_closed() { return },
                        () = replaced => {}
                    }
                }
                None => {
                    if !self
                        .pictures(
                            &id, &device, &tx, &mut held, &mut kept, attach, &session, same,
                        )
                        .await
                    {
                        return;
                    }
                }
            }
        }
    }

    async fn feed(
        &self,
        id: &str,
        mut feed: VideoFeed,
        tx: &mpsc::Sender<Value>,
        seq: &mut u64,
    ) -> bool {
        let unit = |seq: &mut u64, u: &phonedriver_core::device::VideoUnit, flags: u8| {
            *seq += 1;
            json!({"device": id, "seq": *seq, "pts": u.pts_us, "flags": flags, "data": b64(&u.data)})
        };
        for (i, u) in feed.start.iter().enumerate() {
            let flags = flags_of(u) | if i == 0 { RESET } else { 0 };
            if tx.send(unit(seq, u, flags)).await.is_err() {
                return false;
            }
        }
        loop {
            match feed.next.recv().await {
                Ok(u) => {
                    let flags = flags_of(&u);
                    match tx.try_send(unit(seq, &u, flags)) {
                        Ok(()) => {}
                        Err(mpsc::error::TrySendError::Full(_)) => return true,
                        Err(mpsc::error::TrySendError::Closed(_)) => return false,
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => return true,
                Err(broadcast::error::RecvError::Closed) => {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    return true;
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn pictures(
        &self,
        id: &str,
        device: &Arc<dyn Device>,
        tx: &mpsc::Sender<Value>,
        held: &mut tokio::sync::watch::Receiver<super::actor::Held>,
        kept: &mut tokio::time::Interval,
        attach: bool,
        session: &str,
        same: impl Fn(&tokio::sync::watch::Receiver<super::actor::Held>) -> bool,
    ) -> bool {
        let mut tick = tokio::time::interval(POLL);
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    if let Ok(image) = device.screenshot(JPEG_QUALITY).await {
                        let flags = if image.format == ImageFormat::Jpeg { 8 } else { 16 };
                        let note = json!({"device": id, "flags": flags, "w": image.width, "h": image.height, "data": b64(&image.bytes)});
                        if tx.send(note).await.is_err() { return false }
                    }
                }
                changed = held.changed() => {
                    if changed.is_err() { return false }
                    if !same(held) { return true }
                }
                _ = kept.tick(), if attach => { let _ = self.send(id, session, false, DisplayMode::Main, Call::Attach).await; }
                _ = tx.closed() => return false,
            }
        }
    }
}
