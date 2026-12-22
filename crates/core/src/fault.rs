//! Apps that crashed or stopped answering, as a device that is told of them heard it (decision D681).

use std::collections::VecDeque;
use std::time::Duration;

use tokio::time::Instant;

use crate::device::AppId;

/// How many faults a device keeps, oldest dropped first.
const KEPT: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Crashed,
    NotResponding,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fault {
    pub app: AppId,
    pub kind: Kind,
    /// For a crash the exception and the frame that threw it; for an app that stopped answering, what Android was
    /// waiting for.
    pub what: String,
    /// When the host heard of it.
    pub at: Instant,
}

/// What a device has been told of. It changes when a fault is heard and when the device says whether it is being told.
#[derive(Debug, Clone, Default)]
pub struct Faults {
    watching_since: Option<Instant>,
    proven_at: Option<Instant>,
    /// When the device last said it was not being told, or that it had dropped events: nothing before this is covered.
    broke_at: Option<Instant>,
    answered: bool,
    dropped: u64,
    heard: VecDeque<Fault>,
}

impl Faults {
    /// The device says that it is being told of faults, or that it is not, and how long it has been told without a
    /// break. Each `true` also says it was still being told at that moment.
    pub fn watch(&mut self, on: bool, told_for: Duration) {
        let now = Instant::now();
        self.answered = true;
        self.proven_at = on.then_some(now);
        if !on {
            self.watching_since = None;
            self.broke_at = Some(now);
            return;
        }
        let broke = self.broke_at;
        let since = now
            .checked_sub(told_for)
            .map(|told| broke.map_or(told, |at| told.max(at)))
            .unwrap_or(now);
        self.watching_since = Some(self.watching_since.map_or(since, |kept| kept.min(since)));
    }

    /// The device says how many of its events it has dropped in all. More than before is a break in the watch.
    pub fn dropped(&mut self, total: u64) {
        if total > self.dropped {
            self.dropped = total;
            self.watching_since = None;
            self.proven_at = None;
            self.broke_at = Some(Instant::now());
        }
    }

    /// Whether the device has said either way.
    pub fn answered(&self) -> bool {
        self.answered
    }

    /// Whether the device has said since `from` that it is being told. Another tool can take over unannounced.
    pub fn proven_since(&self, from: Instant) -> bool {
        self.proven_at.is_some_and(|at| at >= from)
    }

    pub fn watching(&self) -> bool {
        self.watching_since.is_some()
    }

    /// Whether every fault from `from` on has been heard: the device has been told without a break since then.
    pub fn covers(&self, from: Instant) -> bool {
        self.watching_since.is_some_and(|since| since <= from)
    }

    pub fn hear(&mut self, app: AppId, kind: Kind, what: String) {
        if self.heard.len() == KEPT {
            self.heard.pop_front();
        }
        self.heard.push_back(Fault {
            app,
            kind,
            what,
            at: Instant::now(),
        });
    }

    /// The faults of `app` heard after `after`, oldest first.
    pub fn of<'a>(
        &'a self,
        app: &'a AppId,
        after: Instant,
    ) -> impl DoubleEndedIterator<Item = &'a Fault> {
        self.heard
            .iter()
            .filter(move |f| f.at > after && f.app == *app)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn only_an_unbroken_watch_covers_a_time() {
        let mut faults = Faults::default();
        let before = Instant::now();
        assert!(!faults.covers(before));
        tokio::time::advance(Duration::from_secs(10)).await;
        faults.watch(true, Duration::ZERO);
        let during = Instant::now();
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(faults.covers(during));
        faults.watch(true, Duration::from_secs(11));
        assert!(
            faults.covers(before),
            "the device says it has been told for 11 s, so from before the call"
        );
        faults.watch(false, Duration::ZERO);
        assert!(faults.answered() && !faults.proven_since(during));
        faults.watch(true, Duration::from_secs(600));
        assert!(!faults.covers(during), "a break ends what was covered");
        assert!(
            !faults.covers(before),
            "however long the device says it has been told"
        );
        faults.dropped(3);
        assert!(!faults.covers(during), "a dropped event ends it too");
        tokio::time::advance(Duration::from_secs(1)).await;
        let after = Instant::now();
        faults.watch(true, Duration::from_secs(600));
        assert!(faults.covers(after), "told again since the drop");
        assert!(
            !faults.covers(during),
            "and nothing before the drop is covered, whatever the device claims"
        );
    }
}
