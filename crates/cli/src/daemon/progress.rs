//! Progress lines for steps that are slow the first time (building the iOS runner, pushing the Android agent).
//!
//! A source says what it is doing while a step runs longer than a second. The daemon forwards each line to the
//! connection whose request the step belongs to, when it asked for progress in `hello`, as a JSON-RPC notification
//! (`{"method": "progress", "params": {"message": ...}}`), and the CLI prints it on stderr when that is a terminal.
//!
//! A line belongs to one request. Before this, every line went to every waiting connection: with two agents on two
//! phones, the one waiting on a tap was sent `waiting for a person: sign in to the bank app` from the other's phone.

use std::future::Future;
use std::time::Duration;

use tokio::sync::mpsc;

const AFTER: Duration = Duration::from_secs(1);

/// Where the lines of one request go.
pub type Sink = mpsc::UnboundedSender<String>;

tokio::task_local! {
    static SINK: Sink;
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
