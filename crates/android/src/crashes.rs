//! The crash log followed for as long as a device is held, so that asking whether an app crashed reads nothing from it
//! (decision D1361). Starting `logcat` for each action took 70 ms on a physical phone, 57 of them the process's start.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::Instant;

use crate::adb::{Adb, ShellPacket};

const KEPT_LINES: usize = 2_000;

const FOLLOW: &str = "D=$(date +%s.%N); echo following; exec logcat -b crash -v brief -T \"$D\"";

#[derive(Default)]
struct Heard {
    /// Since when every line written has been heard; nothing while the log is not followed.
    since: Option<Instant>,
    lines: VecDeque<(Instant, String)>,
}

impl Heard {
    fn line(&mut self, line: String) {
        let now = Instant::now();
        if self.since.is_none() {
            self.since = Some(now);
            return;
        }
        self.lines.push_back((now, line));
        if self.lines.len() > KEPT_LINES {
            let (at, _) = self.lines.pop_front().unwrap_or((now, String::new()));
            self.since = Some(at + Duration::from_nanos(1));
        }
    }

    fn after(&self, from: Instant) -> Option<String> {
        self.since.filter(|since| *since <= from)?;
        let lines = self.lines.iter().filter(|(at, _)| *at >= from);
        Some(lines.map(|(_, l)| format!("{l}\n")).collect())
    }
}

pub(crate) struct Tail {
    heard: Arc<Mutex<Heard>>,
    task: tokio::task::JoinHandle<()>,
}

impl Tail {
    pub(crate) fn follow(adb: Adb, serial: String) -> Tail {
        let heard = Arc::<Mutex<Heard>>::default();
        let to = heard.clone();
        let task = tokio::spawn(async move {
            if let Ok(mut stream) = adb.shell_stream(&serial, FOLLOW).await {
                let mut pending = Vec::new();
                while let Ok(Some(packet)) = stream.next().await {
                    let ShellPacket::Stdout(data) = packet else {
                        continue;
                    };
                    pending.extend(data);
                    while let Some(end) = pending.iter().position(|b| *b == b'\n') {
                        let line: Vec<u8> = pending.drain(..=end).collect();
                        let line = String::from_utf8_lossy(&line).trim_end().to_string();
                        to.lock().unwrap_or_else(|e| e.into_inner()).line(line);
                    }
                }
            }
            to.lock().unwrap_or_else(|e| e.into_inner()).since = None;
        });
        Tail { heard, task }
    }

    /// The crash log's lines of the last `ago`, or nothing when it was not followed for all of that time.
    pub(crate) fn since(&self, ago: Duration) -> Option<String> {
        let from = Instant::now().checked_sub(ago)?;
        self.heard
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .after(from)
    }
}

impl Drop for Tail {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn only_a_log_followed_for_all_of_the_time_asked_about_answers_for_it() {
        let mut heard = Heard::default();
        let before = Instant::now();
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(heard.after(before), None);
        heard.line("following".into());
        let during = Instant::now();
        assert_eq!(heard.after(before), None);
        assert_eq!(heard.after(during), Some(String::new()));
        tokio::time::advance(Duration::from_secs(1)).await;
        heard.line("a crash".into());
        assert_eq!(heard.after(during), Some("a crash\n".into()));
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(heard.after(Instant::now()), Some(String::new()));
        for _ in 0..KEPT_LINES {
            heard.line("later".into());
        }
        assert_eq!(heard.after(during), None, "a line it heard was let go");
    }
}
