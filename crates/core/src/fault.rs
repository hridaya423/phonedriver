//! Apps that crashed or stopped answering, as a device that is told of them heard it (decision D681).

use std::collections::VecDeque;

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
    answered: bool,
    dropped: u64,
    heard: VecDeque<Fault>,
}

impl Faults {
    /// The device says that it is being told of faults, or that it is not. Each `true` also says it was still being
    /// told at that moment.
    pub fn watch(&mut self, on: bool) {
        let now = Instant::now();
        self.answered = true;
        self.proven_at = on.then_some(now);
        self.watching_since = on.then(|| self.watching_since.unwrap_or(now));
    }

    /// The device says how many of its events it has dropped in all. More than before is a break in the watch.
    pub fn dropped(&mut self, total: u64) {
        if total > self.dropped {
            self.dropped = total;
            self.watching_since = None;
            self.proven_at = None;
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
    use std::time::Duration;

    use super::*;

    fn app() -> AppId {
        AppId("com.example".into())
    }

    #[tokio::test(start_paused = true)]
    async fn only_an_unbroken_watch_covers_a_time() {
        let mut faults = Faults::default();
        let before = Instant::now();
        assert!(!faults.covers(before));
        tokio::time::advance(Duration::from_secs(1)).await;
        faults.watch(true);
        let during = Instant::now();
        tokio::time::advance(Duration::from_secs(1)).await;
        faults.watch(true);
        assert!(!faults.covers(before));
        assert!(faults.covers(during));
        faults.watch(false);
        assert!(faults.answered() && !faults.proven_since(during));
        faults.watch(true);
        assert!(!faults.covers(during), "a break ends what was covered");
    }

    #[tokio::test(start_paused = true)]
    async fn each_word_from_the_device_proves_the_watch_up_to_then() {
        let mut faults = Faults::default();
        assert!(!faults.answered());
        faults.watch(true);
        tokio::time::advance(Duration::from_secs(1)).await;
        let later = Instant::now();
        assert!(faults.covers(later) && !faults.proven_since(later));
        faults.watch(true);
        assert!(faults.proven_since(later));
    }

    #[tokio::test(start_paused = true)]
    async fn an_apps_faults_are_those_heard_after_a_time_oldest_first() {
        let mut faults = Faults::default();
        faults.hear(app(), Kind::Crashed, "old".into());
        tokio::time::advance(Duration::from_secs(1)).await;
        let after = Instant::now();
        tokio::time::advance(Duration::from_secs(1)).await;
        faults.hear(app(), Kind::NotResponding, "first".into());
        faults.hear(AppId("com.other".into()), Kind::Crashed, "other".into());
        faults.hear(app(), Kind::Crashed, "second".into());
        let asked = app();
        let what: Vec<&str> = faults.of(&asked, after).map(|f| f.what.as_str()).collect();
        assert_eq!(what, ["first", "second"]);
        for n in 0..KEPT {
            faults.hear(app(), Kind::Crashed, n.to_string());
        }
        assert_eq!(faults.of(&app(), after).count(), KEPT);
    }
}
