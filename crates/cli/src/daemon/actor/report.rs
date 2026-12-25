//! The reply after an action: the reads that wait for the screen to be worth reporting, and the diff.

use super::content::at_rest_or_nearly;
use super::typing::REST_UNREAD;
use super::*;

impl Actor {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn finish(
        &mut self,
        s: &mut Session,
        settle: bool,
        cfg: Config,
        started: Duration,
        summary: String,
        via: Option<&'static str>,
        verify: Option<Verify>,
    ) -> Result<ActionResult, Error> {
        if !settle {
            self.unobserved = Some(started);
            return Ok(delivered(s, summary, via));
        }
        self.unobserved = None;
        let device = self.device()?;
        // Content that changed says itself that the app had the input.
        let follows = device.frames_follow() || self.before.is_some();
        let started = if follows {
            started
        } else {
            self.watching(device.landed()).await?;
            self.now()
        };
        let t = Instant::now();
        // A device that sends no frames cannot say when the screen last drew.
        let frames = frames_flow(&*self.device()?);
        let hung = self.until_unanswering(self.working_on.as_deref());
        let next = self
            .ready
            .take()
            .filter(|_| verify.is_none() && (frames || self.before.is_some()));
        let before = self.before.take();
        let said = summary.clone();
        let observed = {
            let observe = Box::pin(async {
                let seen = match before {
                    Some(before) => {
                        let next = next.as_ref().map(|(next, _)| next);
                        Box::pin(self.content(s, &before, next, verify.as_ref(), cfg, started))
                            .await
                    }
                    None => None,
                };
                let from_content = seen.is_some();
                let (st, probe, stalled) = match seen {
                    Some((st, probe)) => (st, Some(probe), false),
                    None => {
                        let ready = next
                            .as_ref()
                            .filter(|_| frames)
                            .map(|(next, arrives)| (&mut *s, next, *arrives));
                        self.settle_probing(cfg, started, true, ready).await
                    }
                };
                self.lap("settle", t);
                if follows {
                    device.landed().await?;
                }
                if stalled {
                    return Err(self.read_interrupted(s, started));
                }
                let next = next.as_ref().map(|(next, _)| next);
                self.report(
                    s,
                    st,
                    probe,
                    summary,
                    via,
                    verify,
                    next,
                    Some((started, cfg.timeout)),
                )
                .await
                .inspect(|_| s.unsure |= from_content)
            });
            tokio::select! {
                biased;
                heard = hung => Err(heard),
                result = observe => Ok(result),
            }
        };
        // Android declared the app unanswering while its screen was being waited for: nothing more of that screen
        // is read, because a read of it does not return until the app answers (decision D682).
        observed.unwrap_or_else(|(app, what)| {
            s.unsure = true;
            let mut result = delivered(s, said, via);
            let heard = Crashed {
                app,
                what,
                not_responding: true,
                earlier: false,
            };
            self.stuck = Some(heard.clone());
            result.crashed = Some(heard);
            Ok(result)
        })
    }

    /// The accessibility tree can lag the pixels: a dialog or an expanding card appears a moment after the screen went
    /// quiet, and a page keeps loading behind a progress bar. Reads again until two reads agree and nothing is loading.
    ///
    /// With `on`, two reads in a row that agree on the next step's target (`Actor::place`) end it too, and the answer
    /// says so (decision D127).
    ///
    /// `read_at` is when the read whose tree is in hand *began*, so the first read made here begins `TREE_STEP` after
    /// that one did and not after it returned: a read's own duration is not waited for twice. On iOS that holds for the
    /// reads after it too, and a page that eases its last points or drops empty views agrees with itself (D1380).
    pub(super) async fn stabilize(
        &self,
        mut tree: RawTree,
        read_at: Option<Duration>,
        until: Instant,
        mut on: Option<(&mut Session, &crate::wire::Next)>,
    ) -> Result<(RawTree, bool), Error> {
        let started = Instant::now();
        let ios = !self.id.starts_with("android:");
        let mut held = self.held(&mut on, &tree);
        let mut wait = read_at.map_or(TREE_STEP, |at| {
            TREE_STEP.saturating_sub(self.now().saturating_sub(at))
        });
        loop {
            tokio::time::sleep(wait).await;
            let asked = Instant::now();
            let next = self.device()?.tree().await?;
            let same = match ios {
                true => at_rest_or_nearly(&tree, &next),
                false => next == tree,
            };
            wait = match ios {
                true => TREE_STEP.saturating_sub(asked.elapsed()),
                false => TREE_STEP,
            };
            // Observed in Files on the API 37 emulator, 1 cold open of the storage root in 6: cards were still being
            // added 1.2 s after the tap, and the reply listed 6 of 17. A clock or a counter changes without growing.
            let growing = next.nodes.len() > tree.nodes.len();
            let earlier = std::mem::replace(&mut tree, next);
            let before = held.take();
            held = self.held(&mut on, &tree);
            if let Some((at, _)) = before.filter(|before| held.as_ref() == Some(before))
                && !tree.comes_over(&earlier, at)
            {
                return Ok((tree, true));
            }
            let limit = if tree.web_view_pending() {
                WEB_VIEW_WAIT
            } else if tree.loading() || growing {
                LOADING_WAIT
            } else {
                TREE_STABLE_WAIT
            };
            if (same && !tree.loading()) || started.elapsed() >= limit || Instant::now() >= until {
                return Ok((tree, false));
            }
        }
    }

    fn held(
        &self,
        on: &mut Option<(&mut Session, &crate::wire::Next)>,
        tree: &RawTree,
    ) -> Option<(Rect, usize)> {
        let (s, next) = on.as_mut()?;
        self.place(s, next, tree)
            .filter(|(_, holds)| *holds)
            .map(|(bounds, _)| (bounds, tree.nodes.len()))
    }

    /// Reads the tree until it has not changed for `CONTENT_HELD`, from a read that began at the time given, or
    /// gives up at `CONTENT_HELD_CAP` with the newest tree and `false`. Frames cannot say this: an app that hitches
    /// while a sheet rises sends none for longer than the settle's quiet, with the title in the tree and the button
    /// not yet (D361).
    async fn holds_still(
        &mut self,
        from: Option<(RawTree, Duration)>,
    ) -> Result<(RawTree, bool), Error> {
        let began = self.now();
        let (mut tree, mut since) = match from {
            Some(held) => held,
            None => (self.device()?.tree().await?, self.now()),
        };
        loop {
            let now = self.now();
            if now.saturating_sub(since) >= CONTENT_HELD {
                return Ok((tree, true));
            }
            if now.saturating_sub(began) >= CONTENT_HELD_CAP {
                return Ok((tree, false));
            }
            tokio::time::sleep(TREE_STEP).await;
            let next = self.device()?.tree().await?;
            if next != tree {
                tree = next;
                since = self.now();
            }
        }
    }

    /// The regions that were still moving by themselves when the settle ended, each with the element that holds it.
    /// An indeterminate progress bar is what `loading` already says.
    fn name_animating(&mut self, rendered: &Rendered) -> Vec<Animating> {
        std::mem::take(&mut self.animating)
            .into_iter()
            .filter_map(|region| {
                let holder = rendered.covering(region);
                if holder.is_some_and(|e| e.role == Role::ProgressIndicator) {
                    return None;
                }
                Some(Animating {
                    r#ref: holder.map(|e| e.r#ref),
                    region,
                })
            })
            .collect()
    }

    /// Reads the screen after a settle and answers with what changed since the agent last saw it.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn report(
        &mut self,
        s: &mut Session,
        st: State,
        probe: Option<Probe>,
        mut summary: String,
        via: Option<&'static str>,
        verify: Option<Verify>,
        next: Option<&crate::wire::Next>,
        action: Option<(Duration, Duration)>,
    ) -> Result<ActionResult, Error> {
        let t = Instant::now();
        let until = t + REPORT_WAIT;
        let open = || Instant::now() < until;
        let mut ready = probe.as_ref().is_some_and(|p| p.ready);
        let mut tree_heard = probe.as_ref().map(|p| p.heard);
        let mut last_read_at = probe.as_ref().map(|p| p.at);
        let (mut tree, mut agreed, mut read_at) = match probe {
            Some(p) => (p.tree, p.stable, Some(p.at)),
            None => {
                last_read_at = Some(self.now());
                let device = self.device()?;
                let tree = if let Some((started, timeout)) =
                    action.filter(|_| self.id.starts_with("android:"))
                {
                    let left = (started + timeout).saturating_sub(self.now());
                    let limit = if left.is_zero() {
                        Config::snapshot().timeout
                    } else {
                        left
                    };
                    match tokio::time::timeout(limit, device.tree()).await {
                        Ok(tree) => tree?,
                        Err(_) => {
                            self.lap("tree", t);
                            return Err(self.read_interrupted(s, started));
                        }
                    }
                } else {
                    device.tree().await?
                };
                (tree, false, None)
            }
        };
        if let Some((app, pressed)) = self.leaving.take() {
            while front_app(&tree) == Some(app.as_str())
                && self.now().saturating_sub(pressed) < LEAVE_WAIT
                && open()
            {
                tokio::time::sleep(TREE_STEP).await;
                last_read_at = Some(self.now());
                tree = self.device()?.tree().await?;
                (agreed, read_at, ready, tree_heard) = (false, None, false, None);
            }
        }
        self.lap("tree", t);
        // A sheet that is closing leaves the Simulator's tree stale for up to a second after its pixels are gone, and
        // two reads in that time agree on the stale screen: Contacts' `Done` listed the sheet half torn down 7 times in
        // 15 under load (D525). A tap made inside one is reported no sooner than `SHEET_AWAY` after it, from reads that
        // agree.
        if self.device()?.info().id.starts_with("sim:")
            && let State::Done {
                changed: true,
                elapsed,
                ..
            } = &st
            && in_a_sheet(s.last.as_ref())
            && self.drew_most_of_the_screen()
        {
            let spent = *elapsed + t.elapsed();
            if spent < SHEET_AWAY {
                tokio::time::sleep(SHEET_AWAY - spent).await;
                last_read_at = Some(self.now());
                tree = self.device()?.tree().await?;
                (agreed, read_at, ready, tree_heard) = (false, None, false, None);
            }
        }
        // A live tree read begun after the frames went still is of the still screen, unless it still shows the screen
        // from before the action: on the test iPhone (iOS 27.0.1) a read after `press home` could give the app that
        // had left.
        let mut built = None;
        let still = matches!(st, State::Done { settled: true, .. }) && self.live_tree() && {
            let now = self.build_noted(s, &tree, tree_heard);
            let changed = s
                .last
                .as_ref()
                .is_some_and(|prev| shows_a_change(prev, &now));
            built = Some(now);
            changed
        };
        let agreed = ready || ((agreed || still) && !tree.loading() && !tree.web_view_pending());
        if !agreed
            && (matches!(st, State::Done { changed: true, .. })
                || verify.is_some()
                || tree.loading())
        {
            let t = Instant::now();
            let on = next.map(|next| (&mut *s, next));
            (tree, ready) = self.stabilize(tree, last_read_at, until, on).await?;
            tree_heard = None;
            built = None;
            self.lap("stabilize", t);
        }
        let render = Instant::now();
        let mut st = Some(st);
        let mut rendered = match built {
            Some(rendered) => rendered,
            None => self.build_noted(s, &tree, tree_heard),
        };
        if !ready && only_lost_lines(s, &rendered) {
            let started = Instant::now();
            while started.elapsed() < CONTENT_WAIT && open() {
                tokio::time::sleep(TREE_STEP).await;
                let tree = self.device()?.tree().await?;
                rendered = self.build(s, &tree, None);
                if !only_lost_lines(s, &rendered) {
                    break;
                }
            }
        }
        let empty_since = Instant::now();
        let mut empty_for = CONTENT_WAIT;
        while rendered.elements.is_empty() && empty_since.elapsed() < empty_for && open() {
            tokio::time::sleep(TREE_STEP).await;
            let tree = self.device()?.tree().await?;
            empty_for = self.content_wait(&tree);
            rendered = self.build(s, &tree, None);
            if rendered.elements.is_empty() {
                self.listed_nothing(&tree, empty_since);
            }
        }
        let arrived = s
            .last
            .as_ref()
            .is_some_and(|prev| matches!(diff(prev, &rendered), DiffOrFull::Full));
        let bare_since = Instant::now();
        let mut filled = None;
        while !ready && arrived && bare(&rendered) {
            let limit = if rendered.loading() {
                SPINNER_WAIT
            } else {
                BARE_WAIT
            };
            if bare_since.elapsed() >= limit || !open() {
                break;
            }
            tokio::time::sleep(TREE_STEP).await;
            let at = self.now();
            let tree = self.device()?.tree().await?;
            rendered = self.build(s, &tree, None);
            filled = Some((tree, at));
        }
        if let Some((tree, at)) = filled.filter(|_| !bare(&rendered)) {
            let tree = self.stabilize(tree, Some(at), until, None).await?.0;
            rendered = self.build(s, &tree, None);
        }
        if std::mem::take(&mut self.late_content)
            && let Some(State::Done {
                settled,
                changed: true,
                ..
            }) = st.as_mut()
        {
            let held = read_at.filter(|_| agreed).map(|at| (tree.clone(), at));
            let (now, quiet) = self.holds_still(held).await?;
            if !quiet {
                *settled = false;
            }
            rendered = self.build(s, &now, None);
        }
        self.read_checkboxes(&mut rendered, s.last.as_ref()).await?;
        let judge = |s: &Session, rendered: &Rendered| {
            verify
                .as_ref()
                .map(|v| v.check(rendered, v.submitted && moved_beyond(s, rendered, v.field)))
        };
        let mut verdict = judge(s, &rendered);
        let in_page = verify
            .as_ref()
            .and_then(|v| v.field)
            .is_some_and(|r| rendered.in_web_view(r));
        let waited = Instant::now();
        while in_page
            && matches!(verdict, Some(Verdict::Failed(_)))
            && waited.elapsed() < WEB_TEXT_WAIT
            && open()
        {
            tokio::time::sleep(TREE_STEP).await;
            let tree = self.device()?.tree().await?;
            rendered = self.build(s, &tree, None);
            self.read_checkboxes(&mut rendered, s.last.as_ref()).await?;
            verdict = judge(s, &rendered);
        }
        if let (Some(v), Some(Verdict::Landed)) = (&verify, &verdict)
            && !v.submitted
            && !v.secure
            && !matches!(&v.expect, Expect::Exactly(t) if t.is_empty())
            && let Some(field) = v.view(&rendered).target
        {
            let waited = Instant::now();
            let mut late = None;
            while search_unanswered(s.last.as_ref(), &rendered, field)
                && waited.elapsed() < SEARCH_WAIT
                && open()
            {
                tokio::time::sleep(TREE_STEP).await;
                let at = self.now();
                let tree = self.device()?.tree().await?;
                rendered = self.build(s, &tree, None);
                late = Some((tree, at));
            }
            if let Some((tree, at)) =
                late.filter(|_| !search_unanswered(s.last.as_ref(), &rendered, field))
            {
                let tree = self.stabilize(tree, Some(at), until, None).await?.0;
                rendered = self.build(s, &tree, None);
            }
        }
        if matches!(verdict, Some(Verdict::Unknown))
            && verify.as_ref().is_some_and(|v| v.past_the_cut(&rendered))
        {
            summary.push_str(REST_UNREAD);
        }
        // Contacts names a new phone field "Phone (Mobile)" and, once it holds text, "Phone": a new ref.
        if let (Some(v), Some(Verdict::Landed)) = (&verify, &verdict)
            && let Some(old) = v.field.filter(|r| rendered.index_of(*r).is_none())
            && let Some(new) = v.view(&rendered).target
        {
            summary = summary.replace(&format!(" into @{old}"), &format!(" into @{new}"));
        }
        if let Some(v) = verify.as_ref().filter(|v| v.secure)
            && let Some(shown) = v.view(&rendered).value
        {
            self.secrets.shown_as(v.typed(), &shown);
        }
        let verified = verdict.as_ref().and_then(Verdict::verified);
        let unverified = match verdict {
            Some(Verdict::Failed(u)) => Some(u),
            _ => None,
        };
        let typed_into = verify
            .as_ref()
            .filter(|_| verified == Some(true))
            .and_then(|v| {
                let replaced = matches!(v.expect, Expect::Exactly(_));
                v.view(&rendered).target.map(|r| (r, replaced))
            });
        let mut echoed = false;
        let (kind, text) = match s.diff_for_reply(&rendered) {
            Some(DiffOrFull::Diff(mut changes)) => {
                if let Some((field, replaced)) = typed_into {
                    let before = changes.len();
                    drop_echo(&mut changes, &rendered, field, replaced);
                    echoed = changes.len() < before;
                }
                (Kind::Diff, DiffOrFull::Diff(changes).text(&rendered))
            }
            _ => (
                Kind::Full,
                rendered.text(&Filters::default()).unwrap_or_default(),
            ),
        };
        let (settled, changed_signal, ms, still) = match st {
            Some(State::Done {
                settled,
                changed,
                elapsed,
                still_changing,
            }) => (settled, changed, elapsed.as_millis() as u32, still_changing),
            _ => (false, false, 0, None),
        };
        self.drew = changed_signal;
        let changed = changed_signal || kind == Kind::Full || !text.is_empty() || echoed;
        let observation = Observation {
            header: rendered.header.clone(),
            text,
            kind,
            changed,
            settled,
            settle_ms: ms,
            still_changing: still,
            loading: rendered.busy(),
            elements: None,
            capture: None,
            empty: false,
            layout: None,
        };
        let animating = self.name_animating(&rendered);
        s.set_last(Some(rendered));
        self.lap("render", render);
        Ok(ActionResult {
            rows: Vec::new(),
            fields: Vec::new(),
            stopped: None,
            at: None,
            path: Vec::new(),
            typed_into,
            set_refs: Vec::new(),
            nochange: self
                .behind_us
                .take()
                .filter(|_| !changed || !settled)
                .map(|us| nochange::NoChange::Behind { ms: us / 1000 }),
            unchanged_repeats: None,
            untouched: None,
            moving: false,
            crashed: None,
            animating,
            ok: true,
            summary,
            via: via.map(str::to_string),
            verified,
            unverified,
            settled,
            settle_ms: ms,
            changed,
            woke: false,
            unlocked: false,
            dismissed: Vec::new(),
            observation,
        })
    }

    pub(super) fn read_interrupted(&mut self, s: &mut Session, started: Duration) -> Error {
        s.unsure = true;
        self.unobserved = Some(started);
        Error::Interrupted {
            detail: "Input sent. The screen read timed out before the result could be confirmed. Check the screen before repeating the action.".into(),
        }
    }
}

fn front_app(tree: &RawTree) -> Option<&str> {
    tree.windows
        .iter()
        .find(|w| w.kind == "application")
        .and_then(|w| w.package.as_deref())
}

impl Actor {
    /// Whether the frames since the action began changed at least 40% of the screen: a sheet leaving, a page pushed,
    /// not a field taking focus or a keyboard rising.
    fn drew_most_of_the_screen(&self) -> bool {
        let screen = self.screen_rect();
        self.motion()
            .and_then(|m| m.drawn(screen))
            .is_some_and(|d| d.inside_ever >= screen.w * screen.h * 0.4)
    }
}

/// How long after a tap made inside a sheet the Simulator's tree is read for the reply.
const SHEET_AWAY: Duration = Duration::from_millis(1500);

/// Whether a sheet is over the screen: iOS puts a dismissing view over a popover and a grabber on a page sheet.
fn in_a_sheet(screen: Option<&Rendered>) -> bool {
    screen.is_some_and(|l| {
        l.elements
            .iter()
            .any(|e| e.dismisses_a_popup() || e.label.as_deref() == Some("Sheet Grabber"))
    })
}

pub(super) fn shows_a_change(prev: &Rendered, now: &Rendered) -> bool {
    match diff(prev, now) {
        DiffOrFull::Full => true,
        DiffOrFull::Diff(changes) => !changes.is_empty(),
    }
}
