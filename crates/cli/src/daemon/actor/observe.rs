//! Reading the screen: the start of an action, settling, snapshots and the reads that fill a snapshot in.

use super::*;
use phonedriver_core::taken::{self, Took};

impl Actor {
    /// Starts an action's clock. What the device reported before it is not the action's doing, but a rotation or a
    /// lost connection still holds afterwards, so those are kept.
    pub(super) fn begin_action(&mut self) -> Duration {
        self.drawn_before = std::mem::take(&mut self.drawn_idle);
        self.bars_touched = false;
        let now = self.now();
        self.moving_before = self
            .moved_idle_at
            .take()
            .is_some_and(|t| now.saturating_sub(t) < Config::action().quiet);
        self.action_began = Some(std::time::Instant::now());
        self.behind_us = None;
        self.during.clear();
        self.animating.clear();
        if let Some(l) = &mut self.live {
            if let Some(m) = &l.motion {
                m.arm();
                m.take_outside();
            }
            let latest = l.frames.skip();
            if latest.seq > 0 {
                self.shown_to = latest
                    .device_us
                    .map(|t| self.shown_to.map_or(t, |s| s.max(t)));
            }
        }
        let gone = self.hear_events();
        if gone {
            self.live = None;
            self.awake = None;
        }
        self.shadow.arm();
        self.now()
    }

    /// Awaits an input while following the screen, so a change it makes before it returns counts from when it showed.
    /// XCTest confirms typed text about 220 ms after the app shows it (iPhone 17 Simulator, iOS 26.5), and the settle
    /// that followed first saw the change then and waited out its quiet window again.
    pub(super) async fn watching<T>(&mut self, input: impl std::future::Future<Output = T>) -> T {
        let mut input = std::pin::pin!(input);
        loop {
            tokio::select! {
                biased;
                out = &mut input => return out,
                sig = next_signal(&mut self.live) => {
                    let at = self.now();
                    if let Some(seen) = self.absorb(sig, at) {
                        self.during.push((at, seen));
                    }
                }
            }
        }
    }

    /// `watching` when `on`, else the input alone.
    pub(super) async fn watching_if<T>(
        &mut self,
        on: bool,
        input: impl std::future::Future<Output = T>,
    ) -> T {
        if on {
            self.watching(input).await
        } else {
            input.await
        }
    }

    /// `started`, or when the device made a gesture it had held back: what the screen did before that is not the
    /// gesture's doing, and the app's time to answer it begins there (decision D882).
    fn since_the_touch(&mut self, started: Duration) -> Duration {
        let Some(held) = self.device().ok().and_then(|d| d.gesture_held_until()) else {
            return started;
        };
        let touched = self.now().saturating_sub(held.elapsed());
        if touched <= started {
            return started;
        }
        self.during.retain(|(at, _)| *at >= touched);
        touched
    }

    pub(super) async fn settle(&mut self, cfg: Config, started: Duration) -> State {
        self.settle_probing(cfg, started, false, None, None).await.0
    }

    /// Where the next step's target is on `tree`, and whether that step could start from this read: the screen is
    /// the kind it was saved on, nothing on it says it is still loading, and the target can be touched (not under
    /// the keyboard, not under a bar, not on a page Android still reports as short of one edge: issue #53, a page
    /// that is sliding in).
    pub(super) fn place(
        &self,
        s: &mut Session,
        next: &crate::wire::Next,
        tree: &RawTree,
    ) -> Option<(Rect, bool)> {
        let now = self.rendered(s, tree, None);
        let found = s.resolve(&next.target, &now).ok()?;
        let bounds = found.element.map(|e| e.bounds)?;
        let holds = !now.header.partial
            && !tree.loading()
            && !tree.web_view_pending()
            && next.on.as_ref().is_none_or(|on| on.differs(&now).is_none())
            && !found.under_keyboard
            && found.covered.is_none();
        Some((bounds, holds))
    }

    /// With `probe`, reads the tree while the screen is quiet but the quiet period is not over, so a reply that needs
    /// the tree after the settle finds it already read. Two equal reads that both started after the last significant
    /// frame are what `stabilize` would have gathered after the settle.
    ///
    /// A settle that ends with nothing changed hands over the one read of that unchanged screen it already made, while
    /// nothing has drawn, changed a window or gone missing since it began (`nothing_since`): a tap that drew nothing
    /// answered `no change` is read once, before the reply, and not once more after it.
    ///
    /// With `ready`, the next step's target is looked for in each read, and two reads in a row that find it at the
    /// same bounds, in a tree that did not grow between them, do for it what two equal trees do for a reply
    /// (decision D127):
    ///
    /// - When the screen has gone quiet as a whole and both reads began `READ_LAG` after its last frame, the next
    ///   step starts from them, whatever else in the tree still differs (`stabilize` goes on from here when the
    ///   second read is not in yet).
    /// - While the screen still moves elsewhere, the settle ends on them, for a target that was not there before
    ///   the action (the flag). Both reads must have begun `READ_LAG` after the last frame that drew over the
    ///   target's bounds, that frame must be `quiet` old, and there must be one, because the tree can list a row
    ///   before it is on the glass. Only this case reads more often than a settle without `ready`: every
    ///   `TREE_STEP` until the target is in the tree, then only when no frame has drawn over it for `READ_LAG`,
    ///   so a page that is sliding in as a whole is not read at all (measured on Settings, API 37 emulator: a read
    ///   every 100 ms through each transition took 9.6 to 14.0 s of a replay's reads against 2.3 to 5.2 s). Once two
    ///   reads in a row agree on the target and nothing has drawn there since, they are not read again: the settle
    ///   ends when the target's own quiet comes, whether or not the screen still moves somewhere else.
    ///
    /// An opt-in native toggle can answer before quiet when two reads after the first frame agree on
    /// exactly one checked-state change. Its reply remains unsettled and the next action resolves afresh.
    ///
    pub(super) async fn settle_probing(
        &mut self,
        cfg: Config,
        started: Duration,
        probe: bool,
        ready: Option<(&mut Session, &crate::wire::Next, bool)>,
        early: Option<&super::checked::Native>,
    ) -> (State, Option<Probe>, bool) {
        let started = self.since_the_touch(started);
        let (mut fed, mut drawn) = (Vec::new(), Vec::new());
        let (st, seen, stalled) =
            Box::pin(self.settle_reading(cfg, started, probe, ready, early, &mut fed, &mut drawn))
                .await;
        if cfg.expect_change.is_some() && self.drawn_ms.is_none() {
            self.drawn_ms = drawn
                .iter()
                .map(|(at, _)| at.saturating_sub(started).as_millis() as u32)
                .max();
        }
        let now = self.now();
        let ended = now.saturating_sub(started);
        let report = if probe {
            self.shadow.end(started, now)
        } else {
            None
        };
        if let Some(record) = settle_record(&cfg, &st, ended, report, fed) {
            self.settles.push(record);
        }
        self.animating = self.motion().map(|m| m.animating()).unwrap_or_default();
        (st, seen, stalled)
    }

    #[allow(clippy::too_many_arguments)]
    async fn settle_reading(
        &mut self,
        cfg: Config,
        started: Duration,
        probe: bool,
        mut ready: Option<(&mut Session, &crate::wire::Next, bool)>,
        mut early: Option<&super::checked::Native>,
        fed: &mut Vec<Value>,
        drawn: &mut Vec<(Duration, Rect)>,
    ) -> (State, Option<Probe>, bool) {
        let mut det = Fed {
            det: Detector::new(cfg, started),
            started,
            fed,
        };
        let mut unseen: Vec<Duration> = Vec::new();
        let floor = cfg.first_change_area;
        if let Some((t, input)) = self.recent
            && (cfg.expect_change.is_none() || t >= started)
        {
            det.feed(input, t);
            note(drawn, &mut unseen, input, t, floor);
        }
        for (t, input) in std::mem::take(&mut self.during) {
            det.feed(input, t.max(started));
            note(drawn, &mut unseen, input, t.max(started), floor);
        }
        if std::mem::take(&mut self.change_seen) {
            let at = started.max(self.now());
            det.feed(Input::WindowChanged, at);
            unseen.push(at);
        }
        if std::mem::take(&mut self.frames_missed) {
            unseen.push(started.max(self.now()));
        }
        let mut placed: Option<Rect> = None;
        let mut found: Option<Found> = None;
        let mut pair: Option<(Found, Found)> = None;
        let mut looked_at = Duration::ZERO;
        let device = if probe { self.device().ok() } else { None };
        let mut reads: Vec<Read> = Vec::new();
        let mut inflight: Option<Inflight> = None;
        let mut probed_at = Duration::ZERO;
        let mut early_from: Option<Duration> = None;
        let mut early_first: Option<Duration> = None;
        let mut early_took = 0u8;
        // The newest read of a screen nothing has said has changed yet. A settle that ends with no change hands it to
        // the reply while nothing has drawn since it began, in place of a read made after the quiet.
        let mut kept: Option<(Duration, u64, RawTree)> = None;
        let stream = self.device().ok();
        let mut confirmed: Option<Option<Duration>> = None;
        let mut presented: Option<(u64, Duration)> = None;
        let mut done_at: Option<Duration> = None;
        let mut holding = false;
        // Whether the next step's target was not on the screen before the action: the one case where the settle may
        // end on the target's own quiet rather than the whole screen's (decision D127's second case).
        let arrives = ready.as_ref().is_some_and(|(_, _, arrives)| *arrives);
        loop {
            if early.is_some()
                && let Some(last) = det.last_significant()
            {
                if unseen.is_empty() && drawn.first().is_some_and(|(t, _)| *t == last) {
                    early_from = Some(last);
                } else {
                    // A window change or a frame that was never seen, or a later repaint: the pair cannot span it.
                    early = None;
                }
            }
            let st = det.poll(self.now());
            // The API 37 emulator's software encoder fell behind a skeleton that a tap put up: its first frame came
            // after the 500 ms a first change is waited for, and 3 taps of 10 replied `no change` with the content
            // still to come. Confirming every quiet against the stream also made 66 taps beside a shimmer the mask
            // did not freeze run past the timeout, so only a reply of no change is confirmed.
            if matches!(
                st,
                State::Done {
                    settled: true,
                    changed: false,
                    ..
                }
            ) && confirmed != Some(det.last_significant())
                && let Some(device) = &stream
            {
                confirmed = Some(det.last_significant());
                let asked = self.now();
                // On an emulator 8 s behind, the catch-up waited as long as the agent said the stream was behind, and
                // a dead tap's settle ran 16.5 s against its 5 s (decision D321).
                let left = (started + cfg.timeout).saturating_sub(asked);
                let current = tokio::time::timeout(left, device.stream_current()).await;
                if current.is_err() {
                    self.behind_us = Some((self.now() - asked).as_micros() as u64);
                }
                if let Ok(Some(current)) = current {
                    if current.is_err() {
                        self.behind_us = Some((self.now() - asked).as_micros() as u64);
                    }
                    det.reopen();
                    while let Ok(sig) =
                        tokio::time::timeout(Duration::ZERO, next_signal(&mut self.live)).await
                    {
                        let at = self.now();
                        if let Some(input) = self.absorb(sig, at) {
                            det.feed(input, at);
                            note(drawn, &mut unseen, input, at, floor);
                        }
                    }
                    if let Ok(Some(t)) = current
                        && self.shown_to.is_some()
                    {
                        presented =
                            Some((t, (self.now() + PRESENTED_WAIT).min(started + cfg.timeout)));
                    }
                    continue;
                }
            }
            // The stream can say it is current while the encoder still holds frames the device presented: on the API
            // 37 emulator a tap's own frame, shown 133 ms after it, arrived 306 ms after the reply said `no change`
            // (decision D284).
            if matches!(
                st,
                State::Done {
                    settled: true,
                    changed: false,
                    ..
                }
            ) && let Some((t, until)) = presented
                && let Some(to) = self.shown_to.filter(|to| *to < t)
            {
                let now = self.now();
                if now < until {
                    if let Ok(sig) =
                        tokio::time::timeout(until - now, next_signal(&mut self.live)).await
                    {
                        let at = self.now();
                        if let Some(input) = self.absorb(sig, at) {
                            det.reopen();
                            det.feed(input, at);
                            note(drawn, &mut unseen, input, at, floor);
                        }
                        if std::mem::take(&mut self.frames_missed) {
                            unseen.push(at);
                        }
                    }
                } else {
                    self.behind_us = Some(t - to);
                    presented = None;
                    det.reopen();
                }
                continue;
            }
            if matches!(st, State::Done { .. }) {
                let now = self.now();
                let since = *done_at.get_or_insert(now);
                holding = device.is_some()
                    && now < since + super::pick::WHEEL_REST_WAIT
                    && super::pick::wheels_moving(&reads, |around| {
                        drawn_over(drawn, &unseen, around)
                    });
            }
            if matches!(st, State::Done { .. }) && !holding {
                let last = det.last_significant();
                let settled = matches!(
                    st,
                    State::Done {
                        settled: true,
                        changed: true,
                        ..
                    }
                );
                // A settle that ended with nothing said to have changed: the screen it read is still the screen.
                let quiet = matches!(
                    st,
                    State::Done {
                        settled: true,
                        changed: false,
                        ..
                    }
                );
                // The screen went quiet as a whole. When two reads made since then agree on the next step's target,
                // that step can start from them, and the reads that wait for every line of the page to agree are
                // not made: a stopwatch's digits or a ticker keep those from ever agreeing.
                if settled
                    && let (Some((a, b)), Some(last)) = (pair, last)
                    && a.at >= last + READ_LAG
                    && let Some(i) = reads.iter().position(|r| r.at == b.at)
                {
                    let newest = reads.swap_remove(i);
                    return (
                        st,
                        Some(Probe {
                            tree: newest.tree,
                            at: newest.at,
                            heard: newest.heard,
                            stable: true,
                            ready: true,
                        }),
                        false,
                    );
                }
                if let Some((at, heard, read)) = inflight.take()
                    && last.map_or(quiet, |last| at >= last + READ_LAG)
                {
                    let began = Instant::now();
                    let left = (started + cfg.timeout).saturating_sub(self.now());
                    let result = tokio::time::timeout(left, read).await;
                    self.lap("tail_read", began);
                    match result {
                        Err(_) => return (st, None, true),
                        Ok(Ok(tree)) if quiet => kept = Some((at, heard, tree)),
                        Ok(Ok(tree)) => reads.push(Read { at, heard, tree }),
                        Ok(Err(_)) => {}
                    }
                }
                let probed = if settled {
                    last.and_then(|last| probe_of(reads, last))
                } else if quiet {
                    // The settle read this while the screen was quiet and nothing has drawn since it began: it is the
                    // screen the reply would have read after the quiet, so the reply is not read again for it.
                    match kept {
                        Some((at, heard, tree)) if nothing_since(drawn, &unseen, at) => {
                            Some(Probe {
                                tree,
                                at,
                                heard,
                                stable: false,
                                ready: false,
                            })
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                return (st, probed, false);
            }
            // What the screen says about the reads in hand, right now: `None` when a frame, a window change or a lost
            // frame has drawn over the target since the older of the two reads began (decision D127's second case).
            let fresh = agreed_over(pair, drawn, &unseen);
            // The target's own quiet is the last thing D127's second case waits for, and this ends the settle on it: a
            // screen still moving somewhere else used to have a read in flight at that moment, and the reply waited
            // for that read. The pair is checked against the screen as it now stands (`fresh`) and not as it stood when
            // the reads came back, so a draw over the target takes it away exactly as it does when one does; a read in
            // flight is left to answer for itself, and takes the same check when it comes.
            if !matches!(st, State::Done { .. })
                && arrives
                && inflight.is_none()
                && let Some(over) = fresh
                && self.now() >= over + cfg.quiet
                && let Some(i) = pair.and_then(|(_, b)| reads.iter().rposition(|r| r.at == b.at))
            {
                let newest = reads.swap_remove(i);
                return (
                    State::Done {
                        settled: true,
                        changed: true,
                        still_changing: None,
                        elapsed: self.now().saturating_sub(started),
                    },
                    Some(Probe {
                        tree: newest.tree,
                        at: newest.at,
                        heard: newest.heard,
                        stable: true,
                        ready: true,
                    }),
                    false,
                );
            }
            if let (Some(device), None) = (&device, &inflight) {
                let now = self.now();
                // Reads in hand that agree on the target and are waiting only for its own quiet are not read again:
                // the wake below ends the settle on them, and a read made now answers a question the reply is not
                // waiting for.
                let waiting = arrives && fresh.is_some_and(|over| now < over + cfg.quiet);
                let wanted = match det.last_significant() {
                    Some(last) => {
                        let due = last + READ_LAG;
                        let arriving = match (&ready, placed) {
                            (Some((_, _, true)), None) => true,
                            (Some((_, _, true)), Some(place)) => drawn_over(drawn, &unseen, place)
                                .is_some_and(|over| now >= over + READ_LAG),
                            _ => false,
                        };
                        (now >= due && reads.iter().filter(|r| r.at >= due).count() < 2)
                            || (arriving && !waiting && now >= looked_at + TREE_STEP)
                    }
                    None => {
                        cfg.expect_change
                            .is_some_and(|w| w >= FIRST_READ_MIN_WINDOW)
                            && now >= started + FIRST_READ
                            && now >= probed_at + FIRST_READ
                    }
                };
                // The tap's own frame is the cue the pair is read on, without waiting `READ_LAG` for the screen to
                // stop: the first read begins here and the second as soon as it comes back. A read the ordinary path
                // wanted at the same moment serves as both, and a settle that already has the pair is never here.
                let early_due = early.is_some()
                    && early_from.is_some()
                    && early_took < 2
                    && unseen.is_empty()
                    && !holding
                    && !self.power_heard;
                let wanted = wanted || early_due || (holding && now >= looked_at + TREE_STEP);
                if wanted {
                    let device = device.clone();
                    looked_at = now;
                    if early_due {
                        early_took += 1;
                        if early_took == 1 {
                            early_first = Some(now);
                        }
                    }
                    inflight = Some((
                        now,
                        self.windows_heard,
                        Box::pin(async move { device.tree().await }),
                    ));
                }
            }
            let now = self.now();
            let reads_due = match (&device, &inflight, det.last_significant()) {
                (Some(_), None, Some(last)) => [
                    Some(last + READ_LAG),
                    Some(looked_at + TREE_STEP),
                    placed
                        .and_then(|place| drawn_over(drawn, &unseen, place))
                        .map(|over| over + READ_LAG),
                ],
                (Some(_), None, None) => [Some(started.max(probed_at) + FIRST_READ), None, None],
                _ => [None; 3],
            };
            let holding_due = [
                holding.then_some(looked_at + TREE_STEP),
                done_at.map(|at| at + super::pick::WHEEL_REST_WAIT),
            ];
            // The moment the target's own quiet comes, when the reads in hand are what D127's second case ends on.
            let quiet_due = fresh.filter(|_| arrives).map(|over| over + cfg.quiet);
            let wake = reads_due
                .into_iter()
                .chain(holding_due)
                .flatten()
                .filter(|t| *t > now)
                .chain(quiet_due.filter(|t| *t > now))
                .chain(det.det.next_deadline())
                .min()
                .map(|t| t.saturating_sub(now));
            tokio::select! {
                sig = next_signal(&mut self.live) => {
                    let at = self.now();
                    if let Some(input) = self.absorb(sig, at) {
                        det.feed(input, at);
                        note(drawn, &mut unseen, input, at, floor);
                    }
                    if std::mem::take(&mut self.frames_missed) {
                        unseen.push(at);
                    }
                }
                (at, heard, read) = finished(&mut inflight) => {
                    if let Ok(tree) = read {
                        if det.last_significant().is_none() {
                            probed_at = self.now();
                            // A first call (a launch right after connecting) has no screen to compare against, and a
                            // polled device has no frames, so the read itself is the change.
                            if self.shown().is_none_or(|shown| shown != tree) {
                                det.feed(Input::WindowChanged, probed_at);
                            } else {
                                kept = Some((at, heard, tree));
                            }
                        } else {
                            if let Some((s, next, _)) = &mut ready {
                                let before = found.take();
                                let place = self.place(s, next, &tree);
                                placed = place.map(|(bounds, _)| bounds);
                                found = place.filter(|(_, holds)| *holds).map(|(bounds, _)| Found {
                                    bounds,
                                    at,
                                    nodes: tree.nodes.len(),
                                });
                                pair = before
                                    .zip(found)
                                    .filter(|(a, b)| a.bounds == b.bounds && a.nodes == b.nodes);
                                if self.shadow.full() {
                                    let done = self.now();
                                    self.shadow.read(
                                        at,
                                        done,
                                        found.is_some(),
                                        heard != self.windows_heard,
                                        drawn.as_slice(),
                                    );
                                }
                                if arrives
                                    && let Some(over) = agreed_over(pair, drawn, &unseen)
                                    && self.now() >= over + cfg.quiet
                                {
                                    let st = State::Done {
                                        settled: true,
                                        changed: true,
                                        still_changing: None,
                                        elapsed: self.now().saturating_sub(started),
                                    };
                                    return (
                                        st,
                                        Some(Probe {
                                            tree,
                                            at,
                                            heard,
                                            stable: true,
                                            ready: true,
                                        }),
                                        false,
                                    );
                                }
                            }
                            // The pair the early reply is read from: two reads after the first frame, in a row and of
                            // one screen (D1342). The attempt is spent here whether or not the pair holds, so a
                            // mismatch is never read again for and the anti-rollback check is never made on a pair
                            // that disagrees.
                            if early_took == 2 && let Some(control) = early.take() {
                                let agrees = reads.last().is_some_and(|r| {
                                    Some(r.at) == early_first
                                        && r.heard == heard
                                        && r.tree == tree
                                });
                                if agrees {
                                    if let Some(sig) = self.signal_now() {
                                        let t = self.now();
                                        if let Some(input) = self.absorb(sig, t) {
                                            det.feed(input, t);
                                            note(drawn, &mut unseen, input, t, floor);
                                        }
                                        if std::mem::take(&mut self.frames_missed) {
                                            unseen.push(t);
                                        }
                                    } else if unseen.is_empty()
                                        && self.live.is_some()
                                        && !self.power_heard
                                        && heard == self.windows_heard
                                        && self.now() < started + cfg.timeout
                                        && early_from.is_some_and(|frame| self.now() < frame + cfg.quiet)
                                        && self.front_seen.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
                                            .and_then(|seen| seen.held(heard))
                                            .is_some_and(|prior| one_control_only(prior, &tree, control))
                                    {
                                        return (
                                            State::Done {
                                                settled: false,
                                                changed: true,
                                                still_changing: None,
                                                elapsed: self.now().saturating_sub(started),
                                            },
                                            Some(Probe { tree, at, heard, stable: true, ready: false }),
                                            false,
                                        );
                                    }
                                }
                            }
                            reads.push(Read { at, heard, tree });
                        }
                    }
                }
                () = async {
                    match wake {
                        Some(nap) => tokio::time::sleep(nap).await,
                        None => std::future::pending().await,
                    }
                } => {}
            }
        }
    }

    pub(super) async fn snapshot(
        &mut self,
        s: &mut Session,
        p: SnapshotParams,
    ) -> Result<Observation, Error> {
        let device = self.device()?;
        let settle = if p.no_settle {
            None
        } else {
            let mut cfg = Config::snapshot();
            if let Some(t) = p.timeout_ms {
                cfg.timeout = Duration::from_millis(t);
            }
            let (cfg, started) = self.observe(cfg, None);
            let t = Instant::now();
            let st = self.settle(cfg, started).await;
            self.lap("settle", t);
            Some(st)
        };
        let before = if p.source {
            Some(self.before_read().await)
        } else {
            None
        };
        let t = Instant::now();
        let mut tree = device.tree().await?;
        // Run a7: a snapshot right after `shell am start` read the screen between two activities and printed a
        // header with no lines. API 37 in three-button navigation reads so for about 350 ms after a navigation:
        // the agent's own retry of an empty tree does not run there, because the taskbar's nodes are in its read.
        let empty_since = Instant::now();
        while !tree.screen_off && prune(&tree).is_empty() && empty_since.elapsed() < CONTENT_WAIT {
            tokio::time::sleep(TREE_STEP).await;
            tree = device.tree().await?;
        }
        let lags = device.web_page_lags();
        let app = tree
            .windows
            .iter()
            .find(|w| w.kind == "application")
            .and_then(|w| w.package.clone());
        let waited_here = app
            .as_ref()
            .is_some_and(|a| self.web_pages_waited.contains(a));
        let page_since = Instant::now();
        while settle.is_some()
            && lags
            && !waited_here
            && tree.web_view_unreadable()
            && page_since.elapsed() < WEB_PAGE_WAIT
        {
            tokio::time::sleep(TREE_STEP).await;
            tree = device.tree().await?;
        }
        let unreadable = lags && tree.web_view_unreadable();
        if let (true, true, Some(app)) = (settle.is_some(), unreadable, app) {
            self.web_pages_waited.insert(app);
        }
        self.lap("tree", t);
        let t = Instant::now();
        let line = settle.map(settle_line);
        let mut rendered = self.build(s, &tree, line);
        self.lap("render", t);
        s.ocr = false;
        if p.pixels || tree_is_hollow(&rendered) {
            match self.merge_pixels(s, &mut rendered).await {
                Ok(()) => s.ocr = true,
                Err(e) if p.pixels => return Err(e),
                Err(_) => {}
            }
        }
        self.read_checkboxes(&mut rendered, s.last.as_ref()).await?;
        let filters = Filters {
            interactive: p.interactive,
            within: p.within,
            max_lines: p.max_lines,
        };
        let counted = s.last.is_none() || (p.diff && s.last.is_some());
        let text = if p.diff && s.last.is_some() {
            match s
                .diff_for_snapshot(&rendered)
                .ok_or_else(unreachable_state)?
            {
                DiffOrFull::Diff(changes) => {
                    (Kind::Diff, DiffOrFull::Diff(changes).text(&rendered))
                }
                DiffOrFull::Full => (
                    Kind::Full,
                    rendered.text(&filters).map_err(|r| stale(r, s))?,
                ),
            }
        } else {
            (
                Kind::Full,
                rendered.text(&filters).map_err(|r| stale(r, s))?,
            )
        };
        let mut text = text;
        let mut sight = None;
        if let Some(before) = before {
            (text.1, sight) =
                Box::pin(self.sourced(&rendered, text.1, p.folder.as_deref(), before)).await;
        }
        if p.audit {
            text.1
                .push_str(&audited(&rendered, sight.as_ref(), p.folder.as_deref()));
        }
        let mut laid = None;
        if p.layout {
            let (said, found) = Box::pin(self.laid_out(s, &tree, &rendered, p.layout_all)).await?;
            text.1.push_str(&said);
            laid = Some(found);
        }
        if unreadable {
            text.1.push_str(WEB_VIEW_UNREADABLE);
        }
        if let Some(cover) = taken::over_front(&tree, self.screen_size()) {
            let kind = if cover.call { Took::Call } else { Took::App };
            let words = self.over_words(kind, cover.package.as_deref());
            self.claimed(&words, tree.window_list());
            text.1.push_str(&format!(
                "\nhint: {words} is over part of this screen: a touch there reaches it, not the app"
            ));
        }
        let capture = if p.capture {
            device.capture_tree().await?
        } else {
            None
        };
        let (settled, ms, still) = match settle {
            Some(State::Done {
                settled,
                elapsed,
                still_changing,
                ..
            }) => (settled, elapsed.as_millis() as u32, still_changing),
            _ => (false, 0, None),
        };
        let obs = Observation {
            header: rendered.header.clone(),
            text: text.1,
            kind: text.0,
            changed: true,
            settled,
            settle_ms: ms,
            still_changing: still,
            loading: rendered.loading(),
            elements: p.elements.then(|| rendered.elements.clone()),
            capture,
            empty: false,
            layout: laid,
        };
        s.set_last(Some(rendered));
        if !counted {
            s.was_shown(true);
        }
        s.whole_unless(filters == Filters::default());
        Ok(obs)
    }

    /// Fetches the screen as it is now for resolving a target. It does not replace what the agent was last shown.
    pub(super) async fn fresh(&mut self, s: &mut Session) -> Result<Rendered, Error> {
        self.hear_events();
        let heard = self.windows_heard;
        let device = self.device()?;
        let mut tree = device.tree().await?;
        let shown_up = self
            .shown
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(keyboard_up);
        self.keyboard_seen |= shown_up;
        if !keyboard_up(&tree) && field_focused(&tree) && self.keyboard_seen {
            let until = Instant::now() + KEYBOARD_APPEARS_WAIT;
            while !keyboard_up(&tree) && Instant::now() < until {
                tokio::time::sleep(TREE_STEP).await;
                tree = device.tree().await?;
            }
        }
        if keyboard_up(&tree) {
            self.keyboard_seen = true;
        }
        if keyboard_up(&tree) && device.info().id.starts_with("ios:") {
            let since = *self.keyboard_since.get_or_insert_with(Instant::now);
            let rest = KEYBOARD_SETTLE.saturating_sub(since.elapsed());
            if !rest.is_zero() {
                tokio::time::sleep(rest).await;
                tree = device.tree().await?;
            }
        }
        if !keyboard_up(&tree) {
            self.keyboard_since = None;
        }
        let mut rendered = self.build(s, &tree, None);
        self.aim_read(&tree, heard);
        if s.ocr {
            self.merge_pixels(s, &mut rendered).await?;
        }
        self.read_checkboxes(&mut rendered, s.last.as_ref()).await?;
        self.guard_view = Some((self.now(), rendered.clone()));
        Ok(rendered)
    }

    /// An action that found no element for its target answers with the screen as it is, against the one the agent
    /// last saw, so the agent need not ask for it (issue #37: the turn that fetched it cost about 8.5k tokens). The
    /// screen is the one the target was looked for on, and the session holds it from here on.
    pub(super) async fn with_screen(&mut self, s: &mut Session, mut e: Error) -> Error {
        let (Error::StaleRef {
            unseen: false,
            screen,
            ..
        }
        | Error::NotFound { screen, .. }) = &mut e
        else {
            return e;
        };
        let now = match self.guard_view.take() {
            Some((_, seen)) => seen,
            None => match self.fresh(s).await {
                Ok(seen) => seen,
                Err(_) => return e,
            },
        };
        *screen = Some(screen_against_last(s, now).into());
        if let Error::NotFound { covered, .. } = &mut e {
            *covered = self.banner().map(Box::new);
        }
        e
    }

    /// A tap on a control with a state of its own is confirmed by that state in the screen after it, not by any change:
    /// a keyboard leaving the screen changes the tree whether or not the tap reached the control (D379).
    pub(super) async fn confirm(
        &mut self,
        s: &mut Session,
        press: Press,
        mut r: ActionResult,
    ) -> Result<ActionResult, Error> {
        let started = Instant::now();
        let mut now = None;
        let verdict = loop {
            let seen = press.verdict(now.as_ref().or(s.last.as_ref()));
            match seen {
                Some(false) if started.elapsed() < CONFIRM_WAIT => {
                    tokio::time::sleep(TREE_STEP).await;
                    now = Some(self.fresh(s).await?);
                }
                other => break other,
            }
        };
        if verdict == Some(false) {
            let shows = press.words();
            r.summary = format!("{}{shows}", crate::wire::NOT_CONFIRMED);
            r.verified = Some(false);
            r.unverified = Some(crate::daemon::verify::Unverified {
                shows,
                hint: "the tap may not have reached it (a keyboard that was leaving takes a touch): `snapshot` shows the screen as it is, and the same tap again is safe when it is still off".into(),
                wrong: false,
            });
        }
        Ok(r)
    }

    /// A web checkbox or radio repaints after the screen has looked settled (up to 3 s on a page that has just loaded in the
    /// emulator), so a read right away still shows the old state and the reply says nothing changed.
    pub(super) async fn await_toggle(
        &mut self,
        s: &mut Session,
        r: Ref,
        was: bool,
    ) -> Result<(), Error> {
        let started = Instant::now();
        while started.elapsed() < TOGGLE_WAIT {
            tokio::time::sleep(TREE_STEP).await;
            let now = self.fresh(s).await?;
            let state = now.index_of(r).map(|i| now.elements[i].state);
            if state.is_none_or(|st| st.contains(ElementState::CHECKED) != was) {
                // Observed on the iOS Simulator: the settle that follows compares against the tree read here, saw no
                // first change, and waited its whole window (2,006 ms within 30 s of an `open`, 500 ms later).
                self.change_seen = true;
                break;
            }
        }
        Ok(())
    }

    /// A web checkbox or radio says neither checkable nor checked in the tree, so its state is read from the screenshot.
    pub(super) async fn read_checkboxes(
        &self,
        rendered: &mut Rendered,
        prev: Option<&Rendered>,
    ) -> Result<(), Error> {
        let screen = self.screen_rect();
        let keyboard = rendered.header.keyboard;
        let unread: Vec<usize> = rendered
            .elements
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                matches!(e.role, Role::Checkbox | Role::Radio)
                    && !e.state.contains(ElementState::CHECKABLE)
                    && !checkbox::readable(e.bounds, screen, keyboard)
                    && rendered.in_web_view(e.r#ref)
            })
            .map(|(i, _)| i)
            .collect();
        for i in unread {
            let known = prev
                .and_then(|p| {
                    p.index_of(rendered.elements[i].r#ref)
                        .map(|j| p.elements[j].state)
                })
                .filter(|st| st.contains(ElementState::CHECKABLE));
            if let Some(st) = known {
                let state = &mut rendered.elements[i].state;
                state.insert(ElementState::CHECKABLE);
                state.set(ElementState::CHECKED, st.contains(ElementState::CHECKED));
            }
        }
        let boxes: Vec<usize> = rendered
            .elements
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                matches!(e.role, Role::Checkbox | Role::Radio)
                    && !e.state.contains(ElementState::CHECKABLE)
                    && e.bounds.w > 0.0
                    && e.bounds.h > 0.0
                    && checkbox::readable(e.bounds, screen, keyboard)
                    && rendered.in_web_view(e.r#ref)
            })
            .map(|(i, _)| i)
            .take(MAX_CHECKBOXES)
            .collect();
        let device = self.device()?;
        if boxes.is_empty()
            || !device
                .info()
                .capabilities
                .contains(Capabilities::SCREENSHOT)
        {
            return Ok(());
        }
        let image = device.screenshot(Quality(100)).await?;
        let rects: Vec<Rect> = boxes.iter().map(|&i| rendered.elements[i].bounds).collect();
        let ticked = tokio::task::spawn_blocking(move || checkbox::ticked(&image.bytes, &rects))
            .await
            .map_err(|e| Error::Transport {
                detail: format!("checkbox task failed: {e}"),
            })??;
        for (&i, on) in boxes.iter().zip(ticked) {
            let state = &mut rendered.elements[i].state;
            state.insert(ElementState::CHECKABLE);
            state.set(ElementState::CHECKED, on);
        }
        Ok(())
    }

    /// Adds the text a screenshot shows and the tree does not. A box keeps the ref of the same text in the last
    /// snapshot, so a ref the agent was shown still names it.
    pub(super) async fn merge_pixels(
        &mut self,
        s: &mut Session,
        rendered: &mut Rendered,
    ) -> Result<(), Error> {
        let Some(screen) = rendered.header.device.as_ref().map(|d| d.screen) else {
            return Ok(());
        };
        let image = self.device()?.screenshot(Quality(100)).await?;
        let boxes =
            tokio::task::spawn_blocking(move || crate::ocr::recognize(&image.bytes, screen))
                .await
                .map_err(|e| Error::Transport {
                    detail: format!("OCR task failed: {e}"),
                })??;
        let mut taken = Vec::new();
        let last: Vec<(Ref, String)> = s
            .last
            .iter()
            .flat_map(|l| l.elements.iter())
            .filter(|e| e.source == Source::Ocr)
            .map(|e| (e.r#ref, e.label.clone().unwrap_or_default()))
            .collect();
        merge(rendered, boxes, |b| {
            match last
                .iter()
                .find(|(r, text)| *text == b.text && !taken.contains(r))
            {
                Some((r, _)) => {
                    taken.push(*r);
                    *r
                }
                None => s.refs.fresh(),
            }
        });
        Ok(())
    }
}

/// Keeps where a frame drew, when it drew more than a caret's blink, for a later look at one element's place. A
/// window event says the screen changed and not where, so it goes with the frames that were never seen.
fn note(
    drawn: &mut Vec<(Duration, Rect)>,
    unseen: &mut Vec<Duration>,
    input: Input,
    at: Duration,
    floor: f32,
) {
    match input {
        Input::WindowChanged => unseen.push(at),
        Input::Frame {
            changed_area_pt2,
            changed_box,
        } if changed_area_pt2 > floor => drawn.push((at, changed_box)),
        Input::Frame { .. } => {}
    }
}

/// When a frame last drew over `place`, or may have: a frame that was never seen and a window event count as drawn
/// there once a seen frame has. `None` while no seen frame has drawn there.
fn drawn_over(drawn: &[(Duration, Rect)], unseen: &[Duration], place: Rect) -> Option<Duration> {
    let seen = drawn
        .iter()
        .filter(|(_, b)| b.clip(place).is_some())
        .map(|(t, _)| *t)
        .max()?;
    Some(unseen.iter().copied().fold(seen, Duration::max))
}

/// The last frame drawn over the target of two reads that agree on it, or one that may have, and only while both
/// reads began `READ_LAG` after it: nothing has drawn there since, so the two still say where the target is. `None`
/// when the pair no longer holds, which is what a draw over the target does to it (decision D127's second case).
fn agreed_over(
    pair: Option<(Found, Found)>,
    drawn: &[(Duration, Rect)],
    unseen: &[Duration],
) -> Option<Duration> {
    let (a, b) = pair?;
    let over = drawn_over(drawn, unseen, b.bounds)?;
    (a.at >= over + READ_LAG).then_some(over)
}

/// Whether nothing has drawn, no window changed and no frame went missing since the read at `at` began: the tree it
/// brought is the screen as it is now, and answers for the reply the way a read made after the quiet would. A frame
/// below `first_change_area` is not kept, as it is not for any other look at what drew (`note`).
fn nothing_since(drawn: &[(Duration, Rect)], unseen: &[Duration], at: Duration) -> bool {
    drawn.iter().all(|(t, _)| *t <= at) && unseen.iter().all(|t| *t <= at)
}

pub(super) fn early_asked() -> bool {
    std::env::var("PHONEDRIVER_EARLY_SETTLE").is_ok_and(|asked| asked == "1")
}

fn one_control_only(a: &RawTree, b: &RawTree, control: &super::checked::Native) -> bool {
    if a.windows.is_empty()
        || a.windows != b.windows
        || a.status_bar != b.status_bar
        || a.outside != b.outside
        || a.nodes.len() != b.nodes.len()
        || a.cut
        || a.unread.is_some()
        || a.screen_off
        || b.cut
        || b.unread.is_some()
        || b.screen_off
        || a.loading()
        || b.loading()
        || a.web_view_pending()
        || b.web_view_pending()
    {
        return false;
    }
    let mut changed = 0;
    for (was, now) in a.nodes.iter().zip(&b.nodes) {
        if was == now {
            continue;
        }
        let mut same = now.clone();
        same.flags = was.flags;
        same.value.clone_from(&was.value);
        if !matches!(was.role, Role::Switch | Role::Checkbox)
            || was.source_id.as_deref() != Some(control.source())
            || was.window != control.window()
            || now.flags.contains(NodeFlags::CHECKED) != control.wanted()
            || !was
                .flags
                .contains(NodeFlags::CHECKABLE | NodeFlags::ENABLED)
            || (was.flags ^ now.flags) != NodeFlags::CHECKED
            || same != *was
        {
            return false;
        }
        changed += 1;
    }
    changed == 1
}

/// How a settle that ended was set and what it was fed, plus what its shadow found, for the trace (`--trace-full`).
fn settle_record(
    cfg: &Config,
    out: &State,
    ended: Duration,
    report: Option<shadow::Report>,
    fed: Vec<Value>,
) -> Option<Value> {
    let State::Done {
        settled,
        changed,
        elapsed,
        ..
    } = *out
    else {
        return None;
    };
    let ms = |d: Duration| (d.as_micros() as f64 / 100.0).round() / 10.0;
    let mut record = json!({
        "expect_ms": cfg.expect_change.map(ms), "quiet_ms": ms(cfg.quiet), "timeout_ms": ms(cfg.timeout),
        "first_area": cfg.first_change_area, "significant_area": cfg.significant_area,
        "settled": settled, "changed": changed, "settle_ms": ms(elapsed),
        "ended_ms": ms(ended), "fed": fed,
    });
    if let Some(report) = report {
        report.write_into(&mut record, ms);
    }
    Some(record)
}

/// The settle's detector and what it was fed, as times since the action began and changed areas (`"window"` for a
/// window change), so a settle can be replayed offline with other parameters.
struct Fed<'a> {
    det: Detector,
    started: Duration,
    fed: &'a mut Vec<Value>,
}

impl Fed<'_> {
    fn feed(&mut self, input: Input, at: Duration) {
        self.det.feed(input, at);
        let ms = (at.saturating_sub(self.started).as_micros() as f64 / 100.0).round() / 10.0;
        self.fed.push(match input {
            Input::WindowChanged => json!([ms, "window"]),
            Input::Frame {
                changed_area_pt2, ..
            } => json!([ms, changed_area_pt2.round()]),
        });
    }

    fn poll(&mut self, now: Duration) -> State {
        self.det.poll(now)
    }

    fn reopen(&mut self) {
        self.det.reopen();
    }

    fn last_significant(&self) -> Option<Duration> {
        self.det.last_significant()
    }
}

pub(super) fn keyboard_up(tree: &RawTree) -> bool {
    tree.windows.iter().any(|w| w.kind == "input_method")
}

pub(super) fn field_focused(tree: &RawTree) -> bool {
    tree.nodes
        .iter()
        .any(|n| n.flags.contains(NodeFlags::FOCUSED | NodeFlags::EDITABLE))
}

/// `now` as a reply carries it, against the screen the session saw last, which it becomes.
pub(super) fn screen_against_last(s: &mut Session, now: Rendered) -> String {
    let text = match s.diff_for_reply(&now) {
        Some(DiffOrFull::Diff(changes)) => DiffOrFull::Diff(changes).text(&now),
        _ => now.text(&Filters::default()).unwrap_or_default(),
    };
    s.set_last(Some(now));
    text
}
