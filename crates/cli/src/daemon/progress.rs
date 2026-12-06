//! Progress lines for steps that are slow the first time (building the iOS runner, pushing the Android agent).
//!
//! A source says what it is doing while a step runs longer than a second. The daemon forwards each line to the
//! connection whose request the step belongs to, when it asked for progress in `hello`, as a JSON-RPC notification
//! (`{"method": "progress", "params": {"message": ...}}`), and the CLI prints it on stderr when that is a terminal.
//!
//! A line belongs to one request. Before this, every line went to every waiting connection: with two agents on two
//! phones, the one waiting on a tap was sent `waiting for a person: sign in to the bank app` from the other's phone.

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::sync::mpsc;

const AFTER: Duration = Duration::from_secs(1);
const GONE_POLL: Duration = Duration::from_millis(50);

/// Where the lines of one request go.
pub type Sink = mpsc::UnboundedSender<String>;

tokio::task_local! {
    static SINK: Sink;
    static HUNG_UP: Arc<AtomicBool>;
}

/// The flag the connection sets when the client of this request has gone away, to hand to the actor with the job.
pub fn hangup() -> Option<Arc<AtomicBool>> {
    HUNG_UP.try_with(Clone::clone).ok()
}

/// Runs `work` for the request whose client sets `flag` when it goes away.
pub async fn hung_up_by<T>(flag: Option<Arc<AtomicBool>>, work: impl Future<Output = T>) -> T {
    match flag {
        Some(flag) => HUNG_UP.scope(flag, work).await,
        None => work.await,
    }
}

/// Whether the client of the request this task works for has gone away. A call made of many separate touches
/// stops between them when it has (D523).
pub fn client_gone() -> bool {
    HUNG_UP
        .try_with(|f| f.load(Ordering::SeqCst))
        .unwrap_or(false)
}

/// Ends when the client of the request this task works for has gone away or cancelled it.
pub async fn gone() {
    while !client_gone() {
        tokio::time::sleep(GONE_POLL).await;
    }
}

/// The sink of the request this task is working for, to hand to a task that does part of its work.
pub fn sink() -> Option<Sink> {
    SINK.try_with(Clone::clone).ok()
}

/// Runs `work` for the request whose lines go to `sink`.
pub async fn told<T>(sink: Option<Sink>, work: impl Future<Output = T>) -> T {
    match sink {
        Some(sink) => SINK.scope(sink, work).await,
        None => work.await,
    }
}

pub fn say(message: String) {
    eprintln!("{message}");
    let _ = SINK.try_with(|sink| sink.send(message));
}

/// Runs `work`; when it is still running after a second, says `message` once.
pub async fn after_a_second<T>(
    message: impl FnOnce() -> String,
    work: impl Future<Output = T>,
) -> T {
    tokio::pin!(work);
    tokio::select! {
        out = &mut work => return out,
        () = tokio::time::sleep(AFTER) => say(message()),
    }
    work.await
}
