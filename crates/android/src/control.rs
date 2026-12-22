//! The control stream: requests with ids, replies matched by id, pushed events.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use phonedriver_core::device::DeviceEvent;
use phonedriver_core::error::{DeviceId, Error, Op};
use phonedriver_core::fault::Faults;
use serde_json::Value;
use tokio::net::TcpStream;
use tokio::net::tcp::OwnedWriteHalf;
use tokio::sync::{broadcast, oneshot, watch};
use tokio::task::JoinHandle;

use crate::adb::Result;
use crate::agent::{read_frame, write_frame};
use crate::{faults, map};

/// The requests waiting for a reply; `None` once the stream has ended, when no reply can come.
type Pending = Arc<Mutex<Option<HashMap<u64, oneshot::Sender<Value>>>>>;

/// Observed through an ssh tunnel to the adb server that stalled without closing: a tap waited 631 s for its reply,
/// until the kernel gave up on the connection, and every other call on the device queued behind it.
const NO_REPLY_MARGIN: Duration = Duration::from_secs(30);

pub struct Control {
    device: DeviceId,
    writer: tokio::sync::Mutex<OwnedWriteHalf>,
    pending: Pending,
    next_id: AtomicU64,
    reader: JoinHandle<()>,
    faults: watch::Receiver<Faults>,
    events: broadcast::Sender<DeviceEvent>,
}

struct Answering<'a> {
    control: &'a Control,
    id: Option<u64>,
}

impl Drop for Answering<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id {
            self.control.forget(id);
        }
    }
}

/// A cancelled write may have sent part of a length-prefixed frame. No later request can safely follow it.
struct Writing<'a> {
    control: &'a Control,
    halfway: bool,
}

impl Drop for Writing<'_> {
    fn drop(&mut self) {
        if self.halfway {
            self.control.sever();
        }
    }
}

impl Control {
    /// Takes over a control stream that has already said hello. Pushed events go to `events`; when the
    /// stream ends, `DeviceEvent::Gone` is sent and every waiting request fails with `DeviceGone`.
    pub fn new(
        device: DeviceId,
        stream: TcpStream,
        density: f32,
        events: broadcast::Sender<DeviceEvent>,
    ) -> Control {
        let (mut read, write) = stream.into_split();
        let pending: Pending = Arc::new(Mutex::new(Some(HashMap::new())));
        let waiting = pending.clone();
        let (heard, faults) = watch::channel(Faults::default());
        let told = events.clone();
        let reader = tokio::spawn(async move {
            while let Ok(frame) = read_frame(&mut read).await {
                if let Some(id) = frame["id"].as_u64() {
                    let sender = waiting
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_mut()
                        .and_then(|w| w.remove(&id));
                    if let Some(tx) = sender {
                        let _ = tx.send(frame);
                    }
                } else if !faults::hear(&heard, &frame)
                    && let Some(event) = map::event(&frame, density)
                {
                    let _ = events.send(event);
                }
            }
            waiting.lock().unwrap_or_else(|e| e.into_inner()).take();
            heard.send_modify(|f| f.watch(false, Duration::ZERO));
            let _ = events.send(DeviceEvent::Gone);
        });
        Control {
            device,
            writer: tokio::sync::Mutex::new(write),
            pending,
            next_id: AtomicU64::new(1),
            reader,
            faults,
            events: told,
        }
    }

    /// Whether the stream from the agent has ended or was given up.
    pub fn ended(&self) -> bool {
        self.reader.is_finished()
            || self
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none()
    }

    /// Gives up a stream that stopped answering: what waits on it fails now and `DeviceEvent::Gone` is sent.
    pub fn sever(&self) {
        self.reader.abort();
        *self.pending.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let _ = self.events.send(DeviceEvent::Gone);
    }

    /// What the agent's activity controller has pushed on this stream.
    pub fn faults(&self) -> watch::Receiver<Faults> {
        self.faults.clone()
    }

    fn forget(&self, id: u64) {
        if let Some(waiting) = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            waiting.remove(&id);
        }
    }

    /// Sends `req` (an object with an `op`) and returns the agent's reply. `op` names the operation in errors.
    /// `runs_for` is how long the request itself may take on the device (a shell command's limit, a gesture's
    /// length); a reply that has not come `NO_REPLY_MARGIN` after that means the link is gone.
    pub async fn request(&self, op: Op, mut req: Value, runs_for: Duration) -> Result<Value> {
        let gone = || Error::DeviceGone {
            id: self.device.clone(),
        };
        debug_assert!(req.get("id").is_none(), "`id` is the channel's: {req}");
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        req["id"] = id.into();
        let (tx, rx) = oneshot::channel();
        let mut writer = self.writer.lock().await;
        match self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            Some(waiting) => waiting.insert(id, tx),
            None => return Err(gone()),
        };
        let mut answering = Answering {
            control: self,
            id: Some(id),
        };
        let mut writing = Writing {
            control: self,
            halfway: true,
        };
        write_frame(&mut *writer, &req).await.map_err(|_| gone())?;
        writing.halfway = false;
        drop(writer);
        let Ok(reply) = tokio::time::timeout(runs_for + NO_REPLY_MARGIN, rx).await else {
            return Err(gone());
        };
        answering.id = None;
        let reply = reply.map_err(|_| gone())?;
        if reply["ok"] == true {
            Ok(reply)
        } else {
            Err(map::reply_error(
                op,
                reply["error"].as_str().unwrap_or("no error text"),
            ))
        }
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tokio::net::{TcpListener, TcpSocket};

    use super::*;

    async fn connected() -> (Control, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (agent, _) = listener.accept().await.unwrap();
        let (events, _) = broadcast::channel(4);
        (Control::new("android:x".into(), host, 2.0, events), agent)
    }

    // Windows loopback swallows a frame that fits its kernel buffers, whatever the buffer sizes are set
    // to, so the room is taken before the stream is handed over: `try_write` until the socket refuses,
    // and the peer never reads. Nothing drains it, so the stream stays full for the whole test.
    async fn connected_with_no_room() -> (Control, TcpStream) {
        const ROOM: u32 = 16 << 10;
        let host = TcpSocket::new_v4().unwrap();
        host.set_send_buffer_size(ROOM).unwrap();
        let agent = TcpSocket::new_v4().unwrap();
        agent.set_recv_buffer_size(ROOM).unwrap();
        agent.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let listener = agent.listen(1).unwrap();
        let host = host.connect(listener.local_addr().unwrap()).await.unwrap();
        let (agent, _) = listener.accept().await.unwrap();
        // A fresh socket is not known to be writable and `try_write` refuses before the reactor says so;
        // readiness is only cleared again by a refused write, which ends the loop.
        host.writable().await.unwrap();
        let chunk = [0u8; 8 << 10];
        let mut filled = 0;
        let mut full = false;
        for _ in 0..1024 {
            match host.try_write(&chunk) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    full = true;
                    break;
                }
                Err(e) => panic!("filling the pipe: {e}"),
            }
        }
        assert!(full, "the pipe took {filled} bytes without filling");
        let (events, _) = broadcast::channel(4);
        (Control::new("android:x".into(), host, 2.0, events), agent)
    }

    fn waiting(control: &Control) -> usize {
        control
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map_or(0, HashMap::len)
    }

    #[tokio::test]
    async fn a_request_dropped_while_it_waits_leaves_no_entry_and_no_reply_of_its_own() {
        let (control, agent) = connected().await;
        let (asked, heard) = oneshot::channel();
        let answer = tokio::spawn(async move {
            let mut agent = agent;
            let abandoned = read_frame(&mut agent).await.unwrap();
            let _ = asked.send(());
            let following = read_frame(&mut agent).await.unwrap();
            write_frame(&mut agent, &json!({"id": abandoned["id"], "ok": true}))
                .await
                .unwrap();
            write_frame(
                &mut agent,
                &json!({"id": following["id"], "ok": true, "tree": []}),
            )
            .await
            .unwrap();
        });
        tokio::select! {
            _ = heard => (),
            result = control.request(Op::Tree, json!({"op": "tree"}), Duration::ZERO) => panic!("{result:?}"),
        }
        assert_eq!(waiting(&control), 0, "the dropped request left its entry");
        let reply = control
            .request(Op::Tree, json!({"op": "tree"}), Duration::ZERO)
            .await
            .unwrap();
        assert_eq!(reply["tree"], json!([]));
        assert_eq!(waiting(&control), 0);
        answer.await.unwrap();
    }

    #[tokio::test]
    async fn a_request_dropped_mid_write_gives_up_the_stream_rather_than_half_a_frame() {
        // Held open: only a given up write may end this stream, not the peer leaving.
        let (control, _agent) = connected_with_no_room().await;
        let mut asking = Box::pin(control.request(Op::Tree, json!({"op": "tree"}), Duration::ZERO));
        tokio::select! {
            biased;
            result = &mut asking => panic!("the write went through a pipe with no room: {result:?}"),
            () = std::future::ready(()) => (),
        }
        drop(asking);
        assert!(
            control.ended(),
            "a request dropped with its write blocked left the stream open to carry the rest of the frame"
        );
        assert!(
            matches!(
                control
                    .request(Op::Tree, json!({"op": "tree"}), Duration::ZERO)
                    .await,
                Err(Error::DeviceGone { .. })
            ),
            "a request after a write was given up was still sent"
        );
    }

    #[tokio::test]
    async fn a_crash_pushed_before_a_reply_is_heard_by_the_time_the_reply_is() {
        let (control, mut agent) = connected().await;
        let faults = control.faults();
        let answer = tokio::spawn(async move {
            let asked = read_frame(&mut agent).await.unwrap();
            for frame in [
                json!({"ev": "fault_watch", "live": true}),
                json!({"ev": "crashed", "process": "com.example", "stack": "java.lang.Error: boom"}),
                json!({"id": asked["id"], "ok": true}),
            ] {
                write_frame(&mut agent, &frame).await.unwrap();
            }
            agent
        });
        control
            .request(Op::Tree, json!({"op": "tree"}), Duration::ZERO)
            .await
            .unwrap();
        assert!(faults.borrow().watching());
        let before = tokio::time::Instant::now() - Duration::from_secs(60);
        let app = phonedriver_core::device::AppId("com.example".into());
        assert_eq!(faults.borrow().of(&app, before).count(), 1);
        drop(answer.await.unwrap());
    }
}
