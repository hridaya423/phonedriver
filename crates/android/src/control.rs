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
            heard.send_modify(|f| f.watch(false));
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
        match self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            Some(waiting) => waiting.insert(id, tx),
            None => return Err(gone()),
        };
        if write_frame(&mut *self.writer.lock().await, &req)
            .await
            .is_err()
        {
            self.forget(id);
            return Err(gone());
        }
        let Ok(reply) = tokio::time::timeout(runs_for + NO_REPLY_MARGIN, rx).await else {
            self.forget(id);
            return Err(gone());
        };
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
    use tokio::net::TcpListener;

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

    #[tokio::test(start_paused = true)]
    async fn a_request_the_agent_never_answers_ends_as_a_gone_device_after_its_own_time_and_the_margin()
     {
        let (control, _agent) = connected().await;
        let started = tokio::time::Instant::now();
        let e = control
            .request(Op::Shell, json!({"op": "shell"}), Duration::from_secs(60))
            .await
            .unwrap_err();
        assert_eq!(
            e,
            Error::DeviceGone {
                id: "android:x".into()
            }
        );
        assert_eq!(started.elapsed(), Duration::from_secs(90));
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_made_after_the_agents_stream_ended_fails_at_once() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (mut agent, _) = listener.accept().await.unwrap();
        let (events, mut heard) = broadcast::channel(4);
        let control = Control::new("android:x".into(), host, 2.0, events);
        tokio::io::AsyncWriteExt::shutdown(&mut agent)
            .await
            .unwrap();
        assert_eq!(heard.recv().await.unwrap(), DeviceEvent::Gone);
        let started = tokio::time::Instant::now();
        let e = control
            .request(Op::Tree, json!({"op": "tree"}), Duration::ZERO)
            .await
            .unwrap_err();
        assert!(matches!(e, Error::DeviceGone { .. }), "{e:?}");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn a_barrier_request_carries_its_number_apart_from_the_requests_own_id() {
        let (control, mut agent) = connected().await;
        let answer = tokio::spawn(async move {
            let asked = read_frame(&mut agent).await.unwrap();
            write_frame(&mut agent, &json!({"id": asked["id"], "ok": true}))
                .await
                .unwrap();
            (asked, agent)
        });
        control
            .request(
                Op::Screenshot,
                crate::device::barrier_request(700),
                Duration::ZERO,
            )
            .await
            .unwrap();
        let (asked, _agent) = answer.await.unwrap();
        assert_eq!(asked["barrier"], 700);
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

    #[tokio::test]
    async fn a_reply_with_the_request_id_is_the_answer() {
        let (control, mut agent) = connected().await;
        let answer = tokio::spawn(async move {
            let asked = read_frame(&mut agent).await.unwrap();
            write_frame(&mut agent, &json!({"id": asked["id"], "ok": true, "n": 7}))
                .await
                .unwrap();
            agent
        });
        let reply = control
            .request(Op::Tree, json!({"op": "tree"}), Duration::ZERO)
            .await
            .unwrap();
        assert_eq!(reply["n"], 7);
        drop(answer.await.unwrap());
    }
}
