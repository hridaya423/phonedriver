//! The screen of a device for a watcher (decision D169): the device's own H.264 stream where it has one, and
//! pictures several times a second where it has none. It reads what the actor published (`Held::device`) and never asks the actor
//! for anything but the one `Attach` a person's click makes, so a watcher cannot hold up an action.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use phonedriver_core::device::{Device, ImageFormat, Quality, VideoFeed, VideoUnit};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, Lines};
use tokio::sync::{broadcast, mpsc};

use super::Daemon;
use super::actor::{Call, Handle};
use phonedriver_core::device::DisplayMode;

/// A unit begins a new decode: the page must reset its decoder first.
pub const RESET: u8 = 4;
pub const KEYFRAME: u8 = 1;
pub const CONFIG: u8 = 2;
/// The least time from the start of one picture of a device with no video to the next.
const PICTURE_EVERY: Duration = Duration::from_millis(250);
/// Pictures sent to a watcher and not yet written. Past this none is taken: a simulator's PNG is megabytes, and a
/// screenshot holds the simulator's lock that actions need.
const PICTURES_QUEUED: usize = 2;
const KEEP_ATTACHED: Duration = Duration::from_secs(60);
const JPEG_QUALITY: Quality = Quality(60);

/// A binary frame is a big endian u32 length of what follows: a flags byte, the unit's time in microseconds (u64,
/// big endian; 0 for a picture) and the bytes (`docs/protocol.md`, `video`).
const FRAME_HEAD: usize = 9;
/// A frame longer than this is not one of the daemon's.
pub const FRAME_MAX: usize = 32 << 20;

/// The time from the start of a picture that took `took` to the start of the next: never less than `PICTURE_EVERY`,
/// and twice a slow screenshot's time, so the device is left idle at least as long as it was busy.
fn picture_gap(took: Duration) -> Duration {
    PICTURE_EVERY.max(took * 2)
}

fn flags_of(u: &VideoUnit) -> u8 {
    (if u.keyframe { KEYFRAME } else { 0 }) | (if u.config { CONFIG } else { 0 })
}

/// One thing a screen's watcher is sent, kept as bytes until the connection says how it wants them.
pub(super) struct Note {
    device: Arc<str>,
    flags: u8,
    seq: Option<u64>,
    size: Option<(u32, u32)>,
    unit: Arc<VideoUnit>,
}

impl Note {
    fn json(&self) -> Value {
        let data = base64::engine::general_purpose::STANDARD.encode(&self.unit.data);
        let mut note = json!({"device": &*self.device, "flags": self.flags, "data": data});
        if let Some(seq) = self.seq {
            note["seq"] = json!(seq);
            note["pts"] = json!(self.unit.pts_us);
        }
        if let Some((w, h)) = self.size {
            note["w"] = json!(w);
            note["h"] = json!(h);
        }
        note
    }

    pub(super) fn line(&self) -> String {
        format!(
            "{}\n",
            json!({"jsonrpc": "2.0", "method": "video", "params": self.json()})
        )
    }
}

async fn write_frame<W: AsyncWrite + Unpin>(
    write: &mut W,
    flags: u8,
    pts_us: u64,
    data: &[u8],
) -> io::Result<()> {
    let Some(len) = Some(FRAME_HEAD + data.len()).filter(|n| *n <= FRAME_MAX) else {
        return Ok(());
    };
    let mut head = [0u8; 4 + FRAME_HEAD];
    head[..4].copy_from_slice(&(len as u32).to_be_bytes());
    head[4] = flags;
    head[5..].copy_from_slice(&pts_us.to_be_bytes());
    write.write_all(&head).await?;
    write.write_all(data).await?;
    write.flush().await
}

/// The start of the next binary frame: its flags and how many bytes of it are left to read, which are the time (8
/// bytes) and the data. `None` when the daemon closed the stream between frames.
pub async fn read_frame_head<R: AsyncRead + Unpin>(
    read: &mut R,
) -> io::Result<Option<(u8, usize)>> {
    let mut len = [0u8; 4];
    if read.read(&mut len[..1]).await? == 0 {
        return Ok(None);
    }
    read.read_exact(&mut len[1..]).await?;
    let len = u32::from_be_bytes(len) as usize;
    if !(FRAME_HEAD..=FRAME_MAX).contains(&len) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("a video frame of {len} bytes"),
        ));
    }
    Ok(Some((read.read_u8().await?, len - 1)))
}

/// A host's `video` notification, which crosses the farm link as JSON, as the binary frame this machine's watcher
/// asked for.
async fn relay_frame<W: AsyncWrite + Unpin>(write: &mut W, line: &str) -> io::Result<()> {
    let note: Value = serde_json::from_str(line).unwrap_or(Value::Null);
    if note["method"] != "video" {
        return Ok(());
    }
    let p = &note["params"];
    let Some(data) = p["data"]
        .as_str()
        .and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok())
    else {
        return Ok(());
    };
    let flags = p["flags"].as_u64().unwrap_or(0) as u8;
    write_frame(write, flags, p["pts"].as_u64().unwrap_or(0), &data).await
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
        tx: mpsc::Sender<Note>,
    ) {
        let device_id: Arc<str> = id.as_str().into();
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
                        open = self.feed(&device_id, feed, &tx, &mut seq) => if !open || tx.is_closed() { return },
                        () = replaced => {}
                    }
                }
                None => {
                    if !self
                        .pictures(
                            &device_id, &device, &tx, &mut held, &mut kept, attach, &session, same,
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
        id: &Arc<str>,
        mut feed: VideoFeed,
        tx: &mpsc::Sender<Note>,
        seq: &mut u64,
    ) -> bool {
        let note = |seq: &mut u64, unit: Arc<VideoUnit>, flags: u8| {
            *seq += 1;
            Note {
                device: id.clone(),
                flags,
                seq: Some(*seq),
                size: None,
                unit,
            }
        };
        for (i, u) in feed.start.iter().enumerate() {
            let flags = flags_of(u) | if i == 0 { RESET } else { 0 };
            if tx.send(note(seq, u.clone(), flags)).await.is_err() {
                return false;
            }
        }
        loop {
            match feed.next.recv().await {
                Ok(u) => {
                    let flags = flags_of(&u);
                    match tx.try_send(note(seq, u, flags)) {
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
        id: &Arc<str>,
        device: &Arc<dyn Device>,
        tx: &mpsc::Sender<Note>,
        held: &mut tokio::sync::watch::Receiver<super::actor::Held>,
        kept: &mut tokio::time::Interval,
        attach: bool,
        session: &str,
        same: impl Fn(&tokio::sync::watch::Receiver<super::actor::Held>) -> bool,
    ) -> bool {
        let mut next = tokio::time::Instant::now();
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(next) => {
                    let started = tokio::time::Instant::now();
                    if tx.max_capacity() - tx.capacity() >= PICTURES_QUEUED {
                        next = started + PICTURE_EVERY;
                        continue;
                    }
                    let image = device.screenshot(JPEG_QUALITY).await;
                    next = started + picture_gap(started.elapsed());
                    if let Ok(image) = image {
                        let flags = if image.format == ImageFormat::Jpeg { 8 } else { 16 };
                        let note = Note {
                            device: id.clone(),
                            flags,
                            seq: None,
                            size: Some((image.width, image.height)),
                            unit: Arc::new(VideoUnit { pts_us: 0, config: false, keyframe: false, data: image.bytes }),
                        };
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

    /// The rest of a `video` connection that asked for `binary`: after the reply it carries nothing but frames, of
    /// this machine's device (`local`) or of a host's, until either side closes it. What the client sends is not read.
    pub(super) async fn binary_video<R, W>(
        self: &Arc<Self>,
        lines: &mut Lines<R>,
        write: &mut W,
        local: Option<(String, String, bool)>,
        legs: &mut super::farm::Legs,
        early: Vec<String>,
    ) where
        R: AsyncBufRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        for line in early {
            if relay_frame(write, &line).await.is_err() {
                return;
            }
        }
        let (mut notes, _feeding) = match local {
            Some((device, session, attach)) => {
                let (tx, rx) = mpsc::channel(super::VIDEO_QUEUE);
                let task = tokio::spawn(self.clone().stream_video(device, session, attach, tx));
                (Some(rx), Some(super::AbortOnDrop(task)))
            }
            None => (None, None),
        };
        loop {
            let sent = tokio::select! {
                line = lines.next_line() => match line {
                    Ok(Some(_)) => Ok(()),
                    _ => return,
                },
                note = async { notes.as_mut().unwrap().recv().await }, if notes.is_some() => match note {
                    Some(n) => write_frame(write, n.flags, n.unit.pts_us, &n.unit.data).await,
                    None => return,
                },
                pushed = legs.pushed(), if notes.is_none() && legs.any() => match pushed {
                    Some(line) => relay_frame(write, &line).await,
                    None => return,
                },
            };
            if sent.is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_back_off_when_screenshots_are_slow() {
        assert_eq!(picture_gap(Duration::from_millis(20)), PICTURE_EVERY);
        assert_eq!(picture_gap(Duration::from_millis(125)), PICTURE_EVERY);
        assert_eq!(
            picture_gap(Duration::from_millis(400)),
            Duration::from_millis(800)
        );
        let took = Duration::from_millis(900);
        assert!(
            picture_gap(took) - took >= took,
            "the device rests as long as the screenshot took"
        );
    }
}
