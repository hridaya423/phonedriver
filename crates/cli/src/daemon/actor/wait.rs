//! `batch` and `wait`.

use std::sync::atomic::Ordering;

use phonedriver_core::nochange::NoChange;

use super::*;
use crate::wire::{
    HANDOFF_TIMEOUT_MS, HumanCondition, LONG_PRESS_OBSERVED, READ, TAP_OBSERVED, Until,
};
use phonedriver_core::error::STOPPED_ANSWERING;
use phonedriver_core::taken::{self, Took};

/// With no `until`, a person is taken to have finished when the screen is another one and nothing has moved on it
/// for this long. A screen that keeps a spinner, a video or a countdown never goes quiet; `until` is for those.
const HANDOFF_QUIET: Duration = Duration::from_secs(3);

fn check_search_tap(
    s: &Session,
    previous: &serde_json::Value,
    action: &Action,
) -> Result<(), Error> {
    if let Action::Tap {
        target: target @ Target::Text { text, role: None },
        count: None,
        long: None,
        select: None,
    } = action
        && let Ok(Step::Act(Action::Set { fields, .. })) = Step::parse(previous)
        && let [field] = fields.as_slice()
        && !field.secret
        && !field.rows
        && field.value == *text
        && matches!(&field.field, Target::Text { text, .. } if text.eq_ignore_ascii_case("search"))
        && let Some(now) = &s.last
        && let Some(input) = now.elements.iter().find(|e| {
            e.role.is_text_entry()
                && e.state.contains(ElementState::FOCUSED)
                && e.value.as_ref() == Some(text)
        })
        && let Err(Error::Ambiguous { query, mut matches }) = s.resolve_tap(target, now)
        && crate::daemon::session::distinct_search_buttons(now, text)
    {
        matches.insert(0, now.line(input));
        return Err(Error::Ambiguous { query, matches });
    }
    Ok(())
}

impl Call {
    /// Takes the time already spent off a wait that is run again after a lost connection, so that it ends when it
    /// was asked to, and leaves it a second to look over the new one. Gives what was taken off.
    pub(crate) fn resume_wait(&mut self, spent: Duration) -> Duration {
        let Call::Wait(p) = self else {
            return Duration::ZERO;
        };
        let default = match p.condition {
            WaitCondition::Human(_) => Duration::from_millis(HANDOFF_TIMEOUT_MS),
            _ => Config::action().timeout,
        };
        let asked = p.timeout_ms.map_or(default, Duration::from_millis);
        let left = asked.saturating_sub(spent).max(Duration::from_secs(1));
        p.timeout_ms = Some(left.as_millis() as u64);
        asked.saturating_sub(left)
    }
}

/// The error of a wait that was run again, saying how long it waited in all.
pub(crate) fn waited_before(earlier: Duration, e: Error) -> Error {
    match e {
        Error::Timeout {
            waited_ms,
            condition,
        } => Error::Timeout {
            waited_ms: waited_ms.saturating_add(earlier.as_millis() as u32),
            condition,
        },
        e => e,
    }
}

/// A `check`'s reply, what the screen showed for its target, and the reading itself — kept only for a `check_same`
/// later in the same batch, which is held to it (decision D1325).
struct Checked {
    done: ActionResult,
    read: Value,
    reading: crate::daemon::check::Reading,
}

/// A `check_same` whose batch does not hold the reading it names. [`crate::wire::check_same_plan`] refuses that before
/// any step runs, so this is a bug; it says so and touches nothing.
fn no_reading(step: usize) -> Error {
    Error::Refused {
        detail: format!(
            "step {} is held to a reading this batch does not hold; nothing was read",
            step + 1
        ),
    }
}

/// `Error::NotFound` as a reply numbers it.
const MISSING: i32 = -32007;
const NO_MATCH: &str = "no match on this screen";
/// The most apps of one kind a job looks through.
const KIN: usize = 4;
/// How many screens of a job a `do` can go back over.
const PAGES_KEPT: usize = 8;

fn one_plain_field(raw: &serde_json::Value) -> Option<crate::wire::SetField> {
    let Ok(Step::Act(Action::Set {
        fields,
        persona: None,
    })) = Step::parse(raw)
    else {
        return None;
    };
    match <[_; 1]>::try_from(fields) {
        Ok([f]) => (!f.secret && !f.rows).then_some(f),
        Err(_) => None,
    }
}

fn one_field_set(field: crate::wire::FieldResult) -> StepResult {
    StepResult {
        summary: "set 1 field".into(),
        dismissed: Vec::new(),
        rows: Vec::new(),
        fields: vec![field],
        verified: None,
        unverified: None,
        crashed: None,
        nochange: None,
    }
}

impl Actor {
    fn on_a_simulator(&self) -> bool {
        self.device().is_ok_and(|d| d.info().id.starts_with("sim:"))
    }

    /// Runs the steps in order, each settled before the next, and stops at the first error. The observation is the
    /// diff from what the agent last saw, so a batch costs one reply however many steps it has.
    pub(super) async fn batch(
        &mut self,
        s: &mut Session,
        p: BatchParams,
    ) -> Result<BatchResult, Error> {
        self.pictures.clear();
        self.aim_afresh();
        self.hold_aim = true;
        let result = match Box::pin(self.kin(s, &p)).await {
            Ok(apps) if apps.len() > 1 => Box::pin(self.in_one_of(s, p, apps)).await,
            Ok(_) => Box::pin(self.batch_steps(s, p)).await,
            Err(e) => Err(e),
        };
        s.made.clear();
        self.hold_aim = false;
        result
    }

    /// The apps a job can mean that begins with an app of notes, photos, files or music and then names something in it:
    /// the one it says first, when that is there. A phone often has several, and the person said "my note".
    async fn kin(&mut self, s: &mut Session, p: &BatchParams) -> Result<Vec<App>, Error> {
        let named = |step: &Step| match step {
            Step::Act(Action::Launch {
                app,
                restart: false,
                jump: None,
                ..
            }) => Some(app.clone()),
            Step::Open { what } => Some(what.clone()),
            _ => None,
        };
        let mut steps = p.steps.iter().map(Step::parse);
        let (Some(Ok(first)), Some(Ok(second))) = (steps.next(), steps.next()) else {
            return Ok(Vec::new());
        };
        let looks = |step: &Step| matches!(step, Step::Look { .. } | Step::Picture);
        let seeks = match &second {
            Step::Act(Action::Tap {
                target: Target::Text { .. },
                ..
            }) => true,
            Step::Look { find: Some(_) } => p.steps.len() == 2,
            _ => false,
        };
        let Some(app) = named(&first).filter(|_| p.reach && seeks) else {
            return Ok(Vec::new());
        };
        let device = self.device()?;
        let exact = match self.app_named(&*device, &app).await {
            Ok(found) => Some(found),
            Err(e) if crate::daemon::dropped(&e) => return Err(e),
            Err(_) => None,
        };
        // An app the job names and the phone has is left only by a job that looks at things.
        let only_looks = steps.all(|step| step.is_ok_and(|step| looks(&step)));
        if finding::sought_in(&app).is_none() || exact.is_some() && !only_looks {
            return Ok(Vec::new());
        }
        if matches!(first, Step::Open { .. }) && exact.is_none() {
            let target = Target::Text {
                text: app.clone(),
                role: None,
            };
            let now = self.fresh(s).await?;
            if !matches!(s.resolve(&target, &now), Err(Error::NotFound { .. })) {
                return Ok(Vec::new());
            }
        }
        let listed = device.apps().await?;
        let mut kin: Vec<App> = exact.into_iter().collect();
        for app in finding::same_kind(&listed, &app) {
            if !kin.iter().any(|k| k.id == app.id) {
                kin.push(app.clone());
            }
        }
        kin.truncate(KIN);
        Ok(kin)
    }

    /// The batch in the first of `apps` that has what its second step names.
    async fn in_one_of(
        &mut self,
        s: &mut Session,
        p: BatchParams,
        apps: Vec<App>,
    ) -> Result<BatchResult, Error> {
        let mut without = Vec::new();
        let seen = s.last.clone();
        let mut result = None;
        for app in &apps {
            let mut p = p.clone();
            p.steps[0] = json!({"kind": "launch", "app": app.id.0});
            s.last.clone_from(&seen);
            self.aim_afresh();
            let mut r = Box::pin(self.batch_steps(s, p)).await?;
            let missing = match &r.failed {
                Some(f) => f.step == 2 && f.error["code"] == MISSING,
                None => r.steps.get(1).is_some_and(|step| {
                    step.summary.starts_with(crate::wire::READ) && step.summary.contains(NO_MATCH)
                }),
            };
            if !missing && let Some(first) = r.steps.first_mut().filter(|_| !without.is_empty()) {
                first.summary.push_str(&format!(
                    " · what comes next is not in {}",
                    without.join(" or ")
                ));
            }
            result = Some(r);
            if !missing {
                break;
            }
            without.push(app.name.clone());
        }
        if without.len() == apps.len()
            && let Some(f) = result.as_mut().and_then(|r| r.failed.as_mut())
            && let Some(said) = f.error["message"].as_str()
        {
            f.error["message"] = json!(format!("{said}; looked in {}", without.join(", ")));
        }
        result.ok_or_else(unreachable_state)
    }

    /// The error of a batch whose connection went. With nothing sent the batch may simply run again; otherwise it
    /// says which steps ran and where it was cut. Only a step's kind is named, never what it was given.
    fn cut(
        &self,
        sent: u64,
        steps: &[serde_json::Value],
        done: &[StepResult],
        failed: Option<&StepFailure>,
        why: Error,
    ) -> Error {
        if self.inputs.load(Ordering::SeqCst) == sent {
            return why;
        }
        let step = |n: usize| {
            let kind = steps.get(n - 1).and_then(|s| s["kind"].as_str());
            format!("step {n} ({})", kind.unwrap_or("step"))
        };
        let (at, mut said) = match failed {
            Some(f) => (
                f.step,
                format!(
                    "{} failed ({}), and the connection to {} was lost",
                    step(f.step),
                    f.error["message"].as_str().unwrap_or_default(),
                    self.id
                ),
            ),
            None if done.len() < steps.len() => {
                let at = done.len() + 1;
                (
                    at,
                    format!(
                        "the connection to {} was lost during {} ({why}), which may or may not have landed",
                        self.id,
                        step(at)
                    ),
                )
            }
            None => (
                steps.len(),
                format!(
                    "the connection to {} was lost after the last step ({why})",
                    self.id
                ),
            ),
        };
        let ran: Vec<String> = done
            .iter()
            .enumerate()
            .map(|(i, d)| format!("{}. {}", i + 1, d.summary))
            .collect();
        match ran.is_empty() {
            true => said.push_str("; no step before it ran"),
            false => said.push_str(&format!("; ran: {}", ran.join("; "))),
        }
        if at < steps.len() {
            said.push_str(&format!("; not run: from step {} on", at + 1));
        }
        said.push_str("; `snapshot` before going on");
        Error::Interrupted { detail: said }
    }

    /// Whether a call of many steps may send its next one: not after the stop switch (D238), and not once its client
    /// went away or cancelled the call (D1224). A step already sent runs to its end.
    pub(super) fn may_go_on(&self) -> Result<(), Error> {
        self.stops.check(&self.id)?;
        match crate::daemon::progress::client_gone() {
            true => Err(Error::Refused {
                detail: "not run, because the client went away or cancelled the call".into(),
            }),
            false => Ok(()),
        }
    }

    fn add_hunted(&mut self, error: &mut serde_json::Value) {
        let hunted = std::mem::take(&mut self.hunted);
        if let (false, Some(said)) = (hunted.is_empty(), error["message"].as_str()) {
            error["message"] = json!(format!("{said}, nor behind {}", hunted.join(", ")));
        }
    }

    async fn batch_steps(&mut self, s: &mut Session, p: BatchParams) -> Result<BatchResult, Error> {
        // The grammar of every `check_same` in the batch, before its first step runs (decision D1325): a name that is
        // not an earlier `check`'s `as`, a forward reference, a name two checks took, a point or a ninth reading is a
        // refusal of the whole batch, so nothing is touched on the strength of a plan this daemon cannot keep.
        let plan =
            crate::wire::check_same_plan(&p.steps).map_err(|detail| Error::Refused { detail })?;
        let asked_for: Vec<usize> = plan.iter().flatten().copied().collect();
        let mut held: Vec<Option<crate::daemon::check::Reading>> =
            (0..p.steps.len()).map(|_| None).collect();
        let baseline = s.last.clone();
        let mut done = Vec::new();
        let mut failed = None;
        let mut unseen_ref = false;
        let mut last: Option<ActionResult> = None;
        let mut typed_into = Vec::new();
        let mut set_refs = Vec::new();
        let mut cold = false;
        let mut left = false;
        let began = Instant::now();
        let mut asked: Vec<(Vec<String>, Instant)> = Vec::new();
        let mut unset: Option<StepFailure> = None;
        s.behind.clear();
        s.tapped.clear();
        s.taps.clear();
        s.made.clear();
        s.added_on = None;
        s.closed = false;
        let sets = |i: usize| p.steps.get(i).is_some_and(|step| step["kind"] == "set");
        let sent = self.inputs.load(Ordering::SeqCst);
        let (mut upcoming, mut alone_to) = (0, 0);
        while let Some(raw) = p.steps.get(upcoming) {
            let mut i = upcoming;
            upcoming += 1;
            if unset.is_some() && !sets(i) {
                break;
            }
            let mut step = Step::parse(raw).map_err(|_| unreachable_state())?;
            let mut end = i + 1;
            if p.reach && p.expect.is_empty() && unset.is_none() && i >= alone_to {
                let fields: Vec<_> = p.steps[i..].iter().map_while(one_plain_field).collect();
                if fields.len() > 1 {
                    let mut params = ActParams {
                        drawn: false,
                        action: Action::Set {
                            fields,
                            persona: None,
                        },
                        approval: None,
                        approved: None,
                        ask: p.ask.clone(),
                        settle: true,
                        timeout_ms: p.timeout_ms,
                        expect_change_ms: p.expect_change_ms,
                        secret_field_only: false,
                        on: None,
                        next: None,
                        expect: Vec::new(),
                    };
                    let run = self.writes_together(s, &params, &p.steps[i..]).await;
                    alone_to = i + run.max(1);
                    if run > 1
                        && let Action::Set { fields, .. } = &mut params.action
                    {
                        fields.truncate(run);
                        end = i + run;
                        step = Step::Act(params.action);
                    }
                }
            }
            if unset.is_some()
                && let Step::Act(action) = &step
                && let Some(field) = self.not_on_the_form(s, action)
            {
                done.push(StepResult {
                    summary: format!("NOT set: no {field:?} on this page either"),
                    dismissed: Vec::new(),
                    rows: Vec::new(),
                    fields: Vec::new(),
                    verified: None,
                    unverified: None,
                    crashed: None,
                    nochange: None,
                });
                continue;
            }
            let (step, bound, semantic) = match step {
                Step::Observed(t) => (
                    Step::Act(Action::Tap {
                        target: Target::Ref { r#ref: t.row },
                        count: None,
                        long: None,
                        select: None,
                    }),
                    Some(t.row),
                    false,
                ),
                Step::LongPress(t) => (
                    Step::Act(Action::Tap {
                        target: Target::Ref { r#ref: t.row },
                        count: None,
                        long: None,
                        select: None,
                    }),
                    None,
                    true,
                ),
                other => (other, None, false),
            };
            let reads = matches!(step, Step::Look { .. });
            let said = self.settles.len();
            let step_began = Instant::now();
            self.asked.clear();
            self.owed = None;
            let anchored = bound
                .map(|_| TAP_OBSERVED)
                .or(semantic.then_some(LONG_PRESS_OBSERVED))
                .filter(|_| i > 0);
            let ready = self.may_go_on().and_then(|()| match anchored {
                Some(kind) => Err(Error::Refused {
                    detail: format!(
                        "a {kind} step is the first step of its batch: the row it names is bound to the screen this session was shown before the batch began, and step {i} ran before it; this step touched nothing"
                    ),
                }),
                None => Ok(()),
            });
            // A first step can be for the notification itself, a later one was written before it came.
            if p.reach
                && ready.is_ok()
                && (i > 0 || reads || matches!(step, Step::Each { .. }))
                && self.banner_over()
            {
                self.banner_gone(s).await?;
            }
            let opens = match &step {
                Step::Open { what } => Some(what.clone()),
                _ => None,
            };
            let (ready, step) = match (ready, step) {
                (Ok(()), Step::Open { what }) => match self.control_or_app(s, &what).await {
                    Ok(action) => (Ok(()), Step::Act(action)),
                    Err(e) => (Err(e), Step::Open { what }),
                },
                other => other,
            };
            let result = match (ready, step) {
                (Err(stopped), _) => Err(stopped),
                // An error on the way to a step is that step's, so the reply still says what the ones before it did.
                (Ok(()), Step::Act(action)) => Box::pin(async {
                    if p.reach && i > 0 && sets(i - 1) {
                        check_search_tap(s, &p.steps[i - 1], &action)?;
                    }
                    let next = p
                        .steps
                        .get(end)
                        .and_then(|raw| match Step::parse(raw).ok()? {
                            Step::Act(Action::Tap { target, .. }) => Some(target),
                            Step::Act(Action::Type { into, .. }) => into,
                            _ => None,
                        })
                        .filter(|target| !matches!(target, Target::Point { .. }))
                        .map(|target| crate::wire::Next { target, on: None });
                    let own = match &action {
                        Action::Tap { target, .. } => Some(target.clone()),
                        Action::Type { into, .. } => into.clone(),
                        _ => None,
                    }
                    .filter(|target| !matches!(target, Target::Point { .. }));
                    let leaves = matches!(action, Action::Launch { .. } | Action::Open { .. });
                    let params = ActParams {
                        drawn: false,
                        action,
                        approval: p.approval.filter(|a| *a == Approval::Autonomous || i == 0),
                        approved: p.approved.clone().filter(|_| i == 0),
                        ask: p.ask.clone(),
                        settle: true,
                        timeout_ms: p.timeout_ms,
                        expect_change_ms: p.expect_change_ms,
                        secret_field_only: false,
                        on: None,
                        next,
                        expect: p.expect.clone(),
                    };
                    s.bound = bound;
                    s.semantic = semantic;
                    let front = |s: &Session| {
                        let app = s.last.as_ref()?.header.app.as_ref()?;
                        Some(app.id.clone())
                    };
                    let was_on = front(s);
                    let before = s.last.clone();
                    let coming =
                        p.steps
                            .get(end)
                            .and_then(|raw| match Step::parse(raw).ok()? {
                                Step::Act(action) => {
                                    reach::wanted(&action).map(|(target, _)| target)
                                }
                                _ => None,
                            });
                    let touches =
                        matches!(params.action, Action::Tap { .. } | Action::Press { .. });
                    if p.reach {
                        self.clear_of_the_keyboard(s, &params.action).await?;
                    }
                    let along = match p.reach {
                        true => Box::pin(self.along_the_page(s, &params)).await?,
                        false => None,
                    };
                    let stays = p.reach
                        && matches!(&params.action, Action::Press { key } if key == "back")
                        && coming.as_ref().is_some_and(|next| self.still_here(s, next));
                    let closed = std::mem::take(&mut s.closed)
                        && matches!(&params.action, Action::Press { key } if key == "back");
                    let along = match stays || closed {
                        true => {
                            let mut here = self.look(s, None).await?;
                            here.summary = match closed {
                                true => "stayed: the page had closed already".into(),
                                false => "stayed: what comes next is on this page, as it was before".into(),
                            };
                            here.rows = Vec::new();
                            Some(here)
                        }
                        false => along,
                    };
                    let named_repeat = p.reach && matches!(reach::wanted(&params.action), Some((Target::Text { text, .. }, true)) if text.trim().eq_ignore_ascii_case("repeat"));
                    let mut params = params;
                    let other_row = match p.reach {
                        true => Box::pin(self.in_the_row_made(s, &mut params)).await.err(),
                        false => None,
                    };
                    let sooner = match p.reach {
                        true if other_row.is_some() => other_row.map(Err),
                        true if along.is_some() => along.map(Ok),
                        true => Box::pin(self.reach_at_once(s, &params)).await?,
                        false => None,
                    };
                    let done_sooner = sooner.is_some();
                    let mut acted = match sooner {
                        Some(done) => done,
                        None => self.act_in_row(s, &params, named_repeat).await,
                    };
                    if p.reach
                        && matches!(params.action, Action::Tap { .. } | Action::Set { .. })
                        && let Err(e) = &acted
                        && self.under_a_banner(e)
                    {
                        self.banner_gone(s).await?;
                        acted = match Box::pin(self.reach_at_once(s, &params)).await? {
                            Some(done) => done,
                            None => self.act_in_row(s, &params, named_repeat).await,
                        };
                    }
                    if matches!(&acted, Err(Error::Refused { detail }) if detail.contains(reach::ANOTHER_ROW))
                    {
                        acted = match Box::pin(self.in_the_row_made(s, &mut params)).await {
                            Ok(()) => self.act_in_row(s, &params, named_repeat).await,
                            Err(e) => Err(e),
                        };
                    }
                    // Found by its name and drawn anew before the touch, which was not sent.
                    if p.reach
                        && matches!(own, Some(Target::Text { .. }))
                        && matches!(acted, Err(Error::StaleRef { .. }))
                    {
                        self.fresh(s).await?;
                        acted = self.act(s, params.clone()).await;
                    }
                    if let (
                        true,
                        Some(target),
                        Err(Error::NotFound { .. } | Error::NotReached { .. }),
                    ) = (cold, own.clone(), &acted)
                    {
                        match self.late_page(s, &params, target).await {
                            Ok(Some(r)) => acted = Ok(r),
                            Ok(None) => {}
                            Err(e) => acted = Err(e),
                        }
                    }
                    let mut done_sooner = done_sooner;
                    if p.reach
                        && !done_sooner
                        && let Some((target, _)) = reach::wanted(&params.action)
                        && reach::lost(&acted, &target)
                    {
                        // What the last tap opened can come after the screen was read: a picker, a dialog.
                        let now = self.fresh(s).await?;
                        if before.as_ref().is_none_or(|b| b.elements != now.elements) {
                            let passed = std::mem::take(&mut self.passed);
                            if let Some(done) = Box::pin(self.reach_at_once(s, &params)).await? {
                                acted = done;
                                done_sooner = true;
                            }
                            self.passed = passed;
                        }
                    }
                    let missing = match &acted {
                        Err(Error::NotFound { .. }) => true,
                        Ok(r) => r
                            .stopped
                            .as_ref()
                            .is_some_and(|f| f.error["code"] == MISSING),
                        _ => false,
                    };
                    if p.reach
                        && matches!(&acted, Err(Error::NotFocused { fields }) if fields.is_empty())
                        && let Some(r) = Box::pin(self.type_on_the_page(s, &params)).await?
                    {
                        acted = Ok(r);
                    }
                    if p.reach
                        && missing
                        && let Some(r) = Box::pin(self.reach_id(s, &params)).await?
                    {
                        acted = Ok(r);
                    }
                    if p.reach
                        && !done_sooner
                        && let Some((target, _)) = reach::wanted(&params.action)
                        && reach::lost(&acted, &target)
                        && let Some(r) = Box::pin(self.reach(s, &params)).await?
                    {
                        acted = Ok(r);
                    }
                    // An app with no settings of its own in sight: the phone's are meant.
                    if opens
                        .as_ref()
                        .is_some_and(|what| what.eq_ignore_ascii_case("settings"))
                        && matches!(params.action, Action::Tap { .. })
                        && matches!(acted, Err(Error::NotFound { .. }))
                    {
                        let settings = reach::relaunch("Settings", true);
                        acted = self.act(s, reach::unasked(&params, settings)).await;
                    }
                    if p.reach
                        && let Err(Error::OffScreen {
                            covered_by: Some(_),
                            scroll_hint,
                            ..
                        }) = &acted
                    {
                        let way = *scroll_hint;
                        acted = Box::pin(self.out_from_under(s, &params, way, named_repeat)).await;
                    }
                    if p.reach && Self::unfocused(&acted) && reach::wanted(&params.action).is_some()
                    {
                        acted = Box::pin(self.out_from_under(s, &params, Direction::Down, false)).await;
                    }
                    if p.reach
                        && let Ok(r) = acted
                    {
                        acted = Box::pin(self.uncover(s, &params, r)).await;
                    }
                    if p.reach
                        && acted.is_ok()
                        && let Action::Open { url, .. } = &params.action
                    {
                        Box::pin(self.page_came(s, &params, url)).await?;
                    }
                    if leaves && acted.is_ok() {
                        self.aimed = None;
                        self.aimed_panels = None;
                    }
                    if p.reach
                        && leaves
                        && let Ok(r) = &mut acted
                        && let Some(note) =
                            Box::pin(self.decline_first_page(s, &params, coming.clone())).await?
                    {
                        r.summary.push_str(&format!(" · {note}"));
                    }
                    if p.reach
                        && let Ok(r) = &mut acted
                        && let dialogs = (end < p.steps.len() || reach::keeps(&params.action))
                        && let Some(note) =
                            Box::pin(self.acknowledge(s, &params, coming.as_ref(), dialogs)).await?
                    {
                        r.summary.push_str(&format!(" · {note}"));
                    }
                    if p.reach
                        && let Ok(r) = &mut acted
                    {
                        match Box::pin(self.decline_permission(s, &params, coming.as_ref())).await {
                            Ok(Some(note)) => r.summary.push_str(&format!(" · {note}")),
                            Ok(None) => {}
                            Err(e) => acted = Err(e),
                        }
                    }
                    if p.reach
                        && matches!(&params.action, Action::Press { key } if key == "back")
                        && let Ok(r) = &mut acted
                        && let Some(before) = &before
                        && let Some(note) =
                            Box::pin(self.back_in_the_app(s, &params, before, coming.as_ref()))
                                .await?
                    {
                        r.summary.push_str(&format!(" · {note}"));
                    }
                    let written = p.reach
                        && acted.is_ok()
                        && end == p.steps.len()
                        && matches!(params.action, Action::Set { .. } | Action::Type { .. });
                    // The keyboard covers half of the page a job ends on, and with it the button it needs next.
                    if written
                        && s.last
                            .as_ref()
                            .is_some_and(|now| now.header.keyboard.is_some())
                        && let Ok(r) = &mut acted
                    {
                        Box::pin(self.without_keyboard(s)).await?;
                        r.observation = self.look(s, None).await?.observation;
                    }
                    if written
                        && s.last.as_ref().is_some_and(reach::unsaved)
                        && let Ok(r) = &mut acted
                    {
                        r.summary
                            .push_str(" · this page has no Save: `back` leaves it, and most such apps save then");
                    }
                    if p.reach
                        && touches
                        && end < p.steps.len()
                        && let Ok(r) = &mut acted
                        && let (Some(before), Some(now)) = (&before, &s.last)
                        && let Some(did) = reach::effect(before, now)
                    {
                        r.summary.push_str(&format!(" → {did}"));
                    }
                    if p.reach
                        && !p.steps[end..].iter().any(|raw| {
                            matches!(Step::parse(raw), Ok(Step::Act(Action::Set { .. })))
                        })
                        && let Ok(r) = &mut acted
                        && let (Some(before), Some(now)) = (&before, &s.last)
                        && let Some(way) = reach::shortcut(
                            before,
                            now,
                            match &params.action {
                                Action::Tap {
                                    target: Target::Text { text, .. },
                                    ..
                                } => text,
                                _ => "",
                            },
                        )
                    {
                        r.summary.push_str(&format!(" · {way}"));
                    }
                    // The step's own tap opened another app (a share, a settings page): the steps after it are for it.
                    if p.reach
                        && acted.is_ok()
                        && let Action::Tap {
                            target: Target::Text { text, .. },
                            ..
                        } = &params.action
                    {
                        s.tapped.clone_from(text);
                        s.taps.push(text.clone());
                        if reach::adds(text) {
                            s.made.clear();
                            s.added_on.clone_from(&before);
                        }
                    }
                    if p.reach
                        && acted.is_ok()
                        && let Action::Set { fields, .. } = &params.action
                        && s.taps.iter().any(|t| reach::adds(t))
                    {
                        let plain = fields.iter().filter(|f| !f.secret);
                        s.made.extend(plain.map(|f| f.value.clone()));
                    }
                    if p.reach && acted.is_ok() && front(s) != was_on {
                        self.aimed = None;
                        self.aimed_panels = None;
                    }
                    if p.reach
                        && acted.is_ok()
                        && let Some(now) = s.last.clone()
                    {
                        if leaves {
                            s.job_app = now.header.app.as_ref().map(|a| a.id.to_string());
                            s.pages.clear();
                        }
                        s.pages.push(now);
                        let old = s.pages.len().saturating_sub(PAGES_KEPT);
                        s.pages.drain(..old);
                    }
                    s.bound = None;
                    s.semantic = false;
                    if leaves || matches!(&params.action, Action::Press { .. }) {
                        self.aimed = None;
                        self.aimed_panels = None;
                    }
                    if leaves {
                        cold = self.started_cold;
                    } else if own.is_some() && acted.is_ok() {
                        cold = false;
                    }
                    acted
                }).await,
                (Ok(()), Step::Check(check)) => {
                    let keep = asked_for.contains(&i);
                    self.check_reading(s, check).await.map(|checked| {
                        if keep {
                            held[i] = Some(checked.reading);
                        }
                        checked.done
                    })
                }
                (Ok(()), Step::CheckSame(held_to)) => match plan[i] {
                    Some(at) => match &held[at] {
                        Some(reading) => self.check_same(s, held_to, reading, at + 1).await,
                        None => Err(no_reading(i)),
                    },
                    None => Err(no_reading(i)),
                },
                (Ok(()), Step::Look { find: Some(find) }) if !p.reach => {
                    self.look(s, Some(&find)).await
                }
                (
                    Ok(()),
                    step @ (Step::Select { .. }
                    | Step::Each { .. }
                    | Step::Around
                    | Step::OnPart { .. }
                    | Step::Move { .. }
                    | Step::Look { .. }),
                ) => {
                    let params = ActParams {
                        drawn: false,
                        action: Action::Press { key: "back".into() },
                        approval: p.approval.filter(|a| *a == Approval::Autonomous || i == 0),
                        approved: p.approved.clone().filter(|_| i == 0),
                        ask: p.ask.clone(),
                        settle: true,
                        timeout_ms: p.timeout_ms,
                        expect_change_ms: None,
                        secret_field_only: false,
                        on: None,
                        next: None,
                        expect: Vec::new(),
                    };
                    match step {
                        Step::Around => Box::pin(self.look_around(s, &params, i + 1)).await,
                        Step::OnPart { part, x, y } => {
                            Box::pin(self.tap_on_part(s, &params, part, (x, y))).await
                        }
                        Step::Each { matching } => {
                            Box::pin(self.read_each(s, &params, &matching)).await
                        }
                        Step::Move {
                            matching,
                            by,
                            after,
                        } => Box::pin(self.arrange(s, &params, &matching, &by, after)).await,
                        Step::Select { matching } => {
                            Box::pin(self.select_all(s, &params, &matching)).await
                        }
                        Step::Look { find } if p.reach => {
                            Box::pin(self.look_down(s, &params, find.as_deref())).await
                        }
                        Step::Look { find } => self.look(s, find.as_deref()).await,
                        _ => Err(unreachable_state()),
                    }
                }
                (Ok(()), Step::Picture) => self.picture(s, i + 1).await,
                (Ok(()), Step::Assert(a)) => self.assert_result(s, a).await.map(|(done, _)| done),
                (
                    Ok(()),
                    Step::Wait {
                        condition,
                        timeout_ms,
                    },
                ) => {
                    self.wait(
                        s,
                        WaitParams {
                            condition,
                            timeout_ms: timeout_ms.or(p.timeout_ms),
                            expect_change_ms: p.expect_change_ms,
                        },
                    )
                    .await
                }
                (Ok(()), Step::Observed(_)) => Err(unreachable_state()),
                (Ok(()), Step::LongPress(_) | Step::Open { .. }) => Err(unreachable_state()),
            };
            let mut result = result;
            // What was pressed to get to a control is told whether or not the step then worked.
            if let Some(note) = self.cleared.take() {
                match &mut result {
                    Ok(r) if r.stopped.is_none() => r.summary.push_str(&format!(" · first {note}")),
                    _ => {
                        if let Some(before) = done.last_mut() {
                            before.summary.push_str(&format!(" · then {note}"));
                        }
                    }
                }
            }
            let ask = (std::mem::take(&mut self.asked), step_began);
            if end > i + 1
                && let Ok(r) = &mut result
            {
                let whole = end - i;
                let mut fields = std::mem::take(&mut r.fields);
                let stop = r.stopped.as_mut().and_then(|f| f.set.take());
                match &stop {
                    Some(stop) => fields.clone_from(&stop.done),
                    None => {
                        let all = format!("set {whole} fields");
                        r.summary = r.summary.replacen(&all, "set 1 field", 1);
                        r.fields = fields.pop().into_iter().collect();
                    }
                }
                i = (i + fields.len()).min(end - 1);
                asked.extend(std::iter::repeat_n(ask.clone(), fields.len()));
                let short = stop.is_some_and(|stop| stop.done.len() < whole);
                done.extend(fields.into_iter().map(one_field_set));
                upcoming = if short { i } else { end };
                if short && r.crashed.is_none() {
                    alone_to = i + 1;
                    set_refs.extend(r.set_refs.iter().copied());
                    last = None;
                    continue;
                }
            }
            asked.push(ask);
            match result {
                Ok(mut r) if r.stopped.is_some() => {
                    typed_into.extend(r.typed_into);
                    set_refs.extend(r.set_refs);
                    failed = r.stopped.take().map(|f| StepFailure { step: i + 1, ..f });
                    if let Some(f) = &mut failed {
                        self.add_hunted(&mut f.error);
                    }
                    if let Some(f) = &failed
                        && p.reach
                        && r.crashed.is_none()
                        && f.error["code"] == MISSING
                        && (unset.is_some() || sets(i + 1))
                    {
                        done.push(StepResult {
                            summary: format!(
                                "NOT set: {}",
                                f.error["message"].as_str().unwrap_or_default()
                            ),
                            dismissed: Vec::new(),
                            rows: Vec::new(),
                            fields: Vec::new(),
                            verified: None,
                            unverified: None,
                            crashed: None,
                            nochange: None,
                        });
                        unset = unset.or(failed.take());
                        failed = None;
                        last = None;
                        continue;
                    }
                    if let (Some(c), Some(f)) = (&r.crashed, &mut failed) {
                        faults::into_error(&mut f.error, c, self.on_a_simulator());
                        self.said(c, step_began);
                    }
                    last = None;
                    break;
                }
                Ok(mut r) => {
                    if p.reach && matches!(r.nochange, Some(NoChange::Drew { .. })) {
                        r.nochange = None;
                        r.summary
                            .push_str(" · it took the tap and is drawn differently");
                    }
                    for touch in self.settles[said..]
                        .iter_mut()
                        .filter_map(|v| v.get_mut("touch"))
                    {
                        touch["step"] = json!(i);
                        touch["changed"] = json!(r.changed);
                        if left {
                            touch["after_new_screen"] = json!(true);
                        }
                    }
                    left |= r.changed && r.observation.kind == Kind::Full;
                    let wrong = r
                        .unverified
                        .clone()
                        .filter(|u| u.wrong && end < p.steps.len());
                    let hung = r.crashed.as_ref().filter(|_| act::unanswering(&r)).cloned();
                    done.push(StepResult {
                        summary: match &hung {
                            Some(c) => format!("{} · not responding: {}", r.summary, c.what),
                            None => r.summary.clone(),
                        },
                        dismissed: r.dismissed.clone(),
                        rows: r.rows.clone(),
                        fields: r.fields.clone(),
                        verified: r.verified,
                        unverified: r.unverified.clone(),
                        crashed: r.crashed.clone(),
                        nochange: r.nochange.clone().filter(|_| r.settled),
                    });
                    if let Some(c) = &r.crashed {
                        self.said(c, step_began);
                    }
                    typed_into.extend(r.typed_into);
                    set_refs.extend(r.set_refs.iter().copied());
                    if !reads || last.is_none() {
                        last = Some(r);
                    }
                    if let Some(c) = hung.filter(|_| i + 1 < p.steps.len()) {
                        failed = Some(StepFailure {
                            step: i + 2,
                            error: Error::Refused {
                                detail: format!(
                                    "not run, because {} {STOPPED_ANSWERING} during step {}: {}",
                                    c.app,
                                    i + 1,
                                    c.what
                                ),
                            }
                            .to_rpc(),
                            set: None,
                        });
                        break;
                    }
                    if let Some(u) = wrong {
                        failed = Some(StepFailure {
                            step: i + 2,
                            error: Error::Refused {
                                detail: format!(
                                    "not run, because the text step {} typed did not land: {}; {}",
                                    i + 1,
                                    u.shows,
                                    u.hint
                                ),
                            }
                            .to_rpc(),
                            set: None,
                        });
                        break;
                    }
                }
                Err(e) if crate::daemon::dropped(&e) => {
                    return Err(self.cut(sent, &p.steps, &done, None, e));
                }
                Err(e) => {
                    if matches!(e, Error::NeedsApproval { .. }) {
                        s.asked_of = Some(self.agent());
                    }
                    unseen_ref = matches!(e, Error::StaleRef { unseen: true, .. });
                    let mut error = e.to_rpc();
                    self.add_hunted(&mut error);
                    if let Some(c) = self.owed.take() {
                        faults::into_error(&mut error, &c, self.on_a_simulator());
                        self.said(&c, step_began);
                    }
                    failed = Some(StepFailure {
                        step: i + 1,
                        error,
                        set: None,
                    });
                    break;
                }
            }
        }
        if let Some(mut first) = unset {
            if let Some(said) = first.error["message"].as_str() {
                first.error["message"] = json!(format!(
                    "{said}; the fields after it are as listed, and nothing after them ran"
                ));
            }
            failed = Some(first);
        }
        let closed = self
            .closing(
                s,
                baseline,
                last.filter(|_| failed.is_none()),
                typed_into,
                &set_refs,
                unseen_ref,
            )
            .await;
        let mut result = match closed {
            Err(e) if crate::daemon::dropped(&e) => {
                return Err(self.cut(sent, &p.steps, &done, failed.as_ref(), e));
            }
            closed => closed?,
        };
        let shown_last = failed.is_none()
            && p.steps
                .last()
                .is_some_and(|raw| matches!(Step::parse(raw), Ok(Step::Look { find: None })));
        if shown_last && result.observation.kind == Kind::Full {
            result.observation.text.clear();
        }
        let simulator = self.on_a_simulator();
        for (i, late) in self.heard_late(&asked, began) {
            let named = match done.get_mut(i) {
                Some(step) => Some(step.crashed.get_or_insert_with(|| late.clone()).clone()),
                None => failed.as_mut().and_then(|f| {
                    if f.error["data"]["fault"].is_null() {
                        faults::into_error(&mut f.error, &late, simulator);
                    }
                    serde_json::from_value::<Crashed>(f.error["data"]["fault"].clone()).ok()
                }),
            };
            if named.is_some_and(|n| n.app == late.app && n.not_responding == late.not_responding) {
                self.said(&late, asked[i].1);
            }
        }
        Ok(BatchResult {
            ok: failed.is_none(),
            steps: done,
            failed,
            settled: result.settled,
            settle_ms: result.settle_ms,
            changed: result.observation.changed,
            animating: result.animating,
            observation: result.observation,
        })
    }

    /// The reply of several actions sent as one call (a batch, a set): `last`, the last action's result, with the
    /// diff from `baseline`, the screen the session had before the first, to the screen now. Without `last` (a call
    /// that failed) the screen is read once.
    pub(super) async fn closing(
        &mut self,
        s: &mut Session,
        baseline: Option<Rendered>,
        last: Option<ActionResult>,
        typed_into: Vec<(Ref, bool)>,
        set_refs: &[Ref],
        unseen_ref: bool,
    ) -> Result<ActionResult, Error> {
        let mut result = match last {
            Some(r) => r,
            None if self.stuck.is_some() => {
                s.unsure = true;
                let mut unread = delivered(s, String::new(), None);
                unread.crashed.clone_from(&self.stuck);
                unread
            }
            None => {
                let tree = self.device()?.tree().await?;
                let mut rendered = self.build(s, &tree, None);
                self.read_checkboxes(&mut rendered, s.last.as_ref()).await?;
                let observation = Observation {
                    header: rendered.header.clone(),
                    text: String::new(),
                    kind: Kind::Full,
                    changed: true,
                    settled: false,
                    settle_ms: 0,
                    still_changing: None,
                    loading: rendered.busy(),
                    elements: None,
                    capture: None,
                    empty: false,
                    layout: None,
                };
                s.set_last(Some(rendered));
                ActionResult {
                    rows: Vec::new(),
                    fields: Vec::new(),
                    stopped: None,
                    at: None,
                    path: Vec::new(),
                    typed_into: None,
                    set_refs: Vec::new(),
                    nochange: None,
                    unchanged_repeats: None,
                    untouched: None,
                    moving: false,
                    crashed: None,
                    animating: Vec::new(),
                    ok: true,
                    summary: String::new(),
                    via: None,
                    verified: None,
                    unverified: None,
                    settled: false,
                    settle_ms: 0,
                    changed: true,
                    woke: false,
                    unlocked: false,
                    dismissed: Vec::new(),
                    observation,
                }
            }
        };
        if unseen_ref {
            result.observation.kind = Kind::Full;
            result.observation.text = String::new();
        } else if let (Some(base), Some(now)) = (&baseline, &s.last) {
            match diff(base, now) {
                DiffOrFull::Diff(mut changes) => {
                    for (field, replaced) in typed_into {
                        drop_echo(&mut changes, now, field, replaced);
                    }
                    drop_set(&mut changes, set_refs);
                    result.observation.kind = Kind::Diff;
                    result.observation.text = DiffOrFull::Diff(changes).text(now);
                }
                DiffOrFull::Full => {
                    result.observation.kind = Kind::Full;
                    result.observation.text = now.text(&Filters::default()).unwrap_or_default();
                }
            }
        } else if let Some(now) = &s.last {
            result.observation.kind = Kind::Full;
            result.observation.text = now.text(&Filters::default()).unwrap_or_default();
        }
        result.observation.changed = result.observation.kind == Kind::Full
            || !result.observation.text.is_empty()
            || result.changed;
        Ok(result)
    }

    /// Reads the value the screen shows for a target, on a fresh read of the screen the step before left settled,
    /// and fails when `equals` names another (decision D113). Nothing is touched. The session holds the screen read.
    /// What was read comes back beside the result as `{label, value}` (decision D1043).
    pub(super) async fn check(
        &mut self,
        s: &mut Session,
        p: CheckParams,
    ) -> Result<(ActionResult, Value), Error> {
        let checked = self.check_reading(s, p).await?;
        Ok((checked.done, checked.read))
    }

    /// [`Actor::check`] with the reading itself, which a `check_same` later in the same batch is held to
    /// (decision D1325).
    async fn check_reading(&mut self, s: &mut Session, p: CheckParams) -> Result<Checked, Error> {
        if matches!(p.target, Target::Point { .. }) {
            return Err(Error::Refused {
                detail: "a check reads an element, so its target is a text or a ref, not a point; nothing was read".into(),
            });
        }
        let step = journal::check(&p, s);
        let now = self.fresh(s).await?;
        let found = s.resolve_read(&p.target, &now)?;
        let i = found
            .element
            .as_ref()
            .and_then(|e| now.index_of(e.r#ref))
            .ok_or_else(unreachable_state)?;
        let asked = match &p.target {
            Target::Text { text, .. } => Some(text.as_str()),
            _ => None,
        };
        let label = asked.map_or_else(|| format!("@{}", now.elements[i].r#ref), str::to_string);
        let reading = crate::daemon::check::read(&now, i, asked).map_err(|why| Error::Refused {
            detail: format!("{why}; nothing was read"),
        })?;
        if let Some(expected) = p.equals.as_deref().filter(|e| !reading.equals(e)) {
            let shows = reading.shown_against(expected);
            return Err(Error::NotAsExpected {
                what: reading.name,
                shows,
                expected: expected.to_string(),
            });
        }
        let summary = match &p.name {
            Some(name) => format!("{} · {name}", reading.line()),
            None => reading.line(),
        };
        let read = json!({"label": label, "value": reading.value});
        let mut step = step;
        step["summary"] = json!(summary);
        s.journal.push(step);
        let done = self.read_only(s, now, summary);
        Ok(Checked {
            done,
            read,
            reading,
        })
    }

    /// Reads a target on a fresh read of the screen the step before left settled and fails unless it is exactly the
    /// value step `earlier` of this batch read (decision D1325): the reading that proves an edit left the screen as
    /// it was. The value is the screen's on both sides, compared as text and never typed, tapped or joined into
    /// anything.
    pub(super) async fn check_same(
        &mut self,
        s: &mut Session,
        p: CheckSameParams,
        held: &crate::daemon::check::Reading,
        earlier: usize,
    ) -> Result<ActionResult, Error> {
        let value = crate::daemon::check::hold(held).map_err(|why| Error::Refused {
            detail: format!(
                "step {earlier} read {why}, and a check_same holds a target to a whole value it read; nothing was read"
            ),
        })?;
        let now = self.fresh(s).await?;
        let found = s.resolve_read(&p.target, &now)?;
        let i = found
            .element
            .as_ref()
            .and_then(|e| now.index_of(e.r#ref))
            .ok_or_else(unreachable_state)?;
        let asked = match &p.target {
            Target::Text { text, .. } => Some(text.as_str()),
            _ => None,
        };
        let reading = crate::daemon::check::read(&now, i, asked).map_err(|why| Error::Refused {
            detail: format!("{why}; nothing was read"),
        })?;
        let same =
            crate::daemon::check::same_value(value, &reading).map_err(|why| Error::Refused {
                detail: format!(
                    "{why}, so it cannot be held to what step {earlier} read; nothing was read"
                ),
            })?;
        if !same {
            return Err(Error::NotAsExpected {
                what: reading.name,
                shows: reading.value,
                expected: value.to_string(),
            });
        }
        let summary = format!("{} · the same as step {earlier} read", reading.line());
        s.journal.push(journal::manual(&summary));
        Ok(self.read_only(s, now, summary))
    }

    /// The result of a step that only read the screen (`check`, `check_same`, decisions D1043 and D1325): no rows, no
    /// fields, nothing touched, and the screen this step read is the session's last.
    fn read_only(&self, s: &mut Session, now: Rendered, summary: String) -> ActionResult {
        let (kind, text) = answer(s, &now);
        let changed = kind == Kind::Full || !text.is_empty();
        let observation = Observation {
            header: now.header.clone(),
            text,
            kind,
            changed,
            settled: false,
            settle_ms: 0,
            still_changing: None,
            loading: now.busy(),
            elements: None,
            capture: None,
            empty: false,
            layout: None,
        };
        s.set_last(Some(now));
        ActionResult {
            rows: Vec::new(),
            fields: Vec::new(),
            stopped: None,
            at: None,
            path: Vec::new(),
            typed_into: None,
            set_refs: Vec::new(),
            nochange: None,
            unchanged_repeats: None,
            untouched: None,
            moving: false,
            crashed: None,
            animating: Vec::new(),
            ok: true,
            summary,
            via: None,
            verified: None,
            unverified: None,
            settled: false,
            settle_ms: 0,
            changed,
            woke: false,
            unlocked: false,
            dismissed: Vec::new(),
            observation,
        }
    }

    /// A `snapshot` step of a batch: the screen as `snapshot` shows it, or with `find` the lines that match, as the
    /// step's rows (decision D1190). Nothing is touched, and the session holds the screen read.
    pub(super) async fn look(
        &mut self,
        s: &mut Session,
        find: Option<&str>,
    ) -> Result<ActionResult, Error> {
        let now = self.fresh(s).await?;
        let (summary, rows) = match find {
            Some(text) => {
                let found = s.find(&now, text, None);
                let summary = match found.is_empty() {
                    true => format!("{READ}{text:?}: {NO_MATCH}"),
                    false => format!("{READ}{text:?}"),
                };
                (summary, found)
            }
            None => {
                let text = now.text(&Filters::default()).unwrap_or_default();
                let device = crate::wire::device_line_at(&text);
                let lines = text
                    .lines()
                    .enumerate()
                    .filter(|(i, _)| Some(*i) != device)
                    .map(|(_, l)| l.to_string())
                    .collect();
                (format!("{READ}the screen"), lines)
            }
        };
        let observation = Observation {
            header: now.header.clone(),
            text: String::new(),
            kind: Kind::Diff,
            changed: false,
            settled: false,
            settle_ms: 0,
            still_changing: None,
            loading: now.busy(),
            elements: None,
            capture: None,
            empty: false,
            layout: None,
        };
        s.set_last(Some(now));
        Ok(ActionResult {
            rows,
            fields: Vec::new(),
            stopped: None,
            at: None,
            path: Vec::new(),
            typed_into: None,
            set_refs: Vec::new(),
            nochange: None,
            unchanged_repeats: None,
            untouched: None,
            moving: false,
            crashed: None,
            animating: Vec::new(),
            ok: true,
            summary,
            via: None,
            verified: None,
            unverified: None,
            settled: false,
            settle_ms: 0,
            changed: false,
            woke: false,
            unlocked: false,
            dismissed: Vec::new(),
            observation,
        })
    }

    pub(super) async fn wait(
        &mut self,
        s: &mut Session,
        p: WaitParams,
    ) -> Result<ActionResult, Error> {
        let condition = p.condition.clone();
        let mut step = journal::wait(&condition, s);
        let on = match condition {
            WaitCondition::Settled(_) | WaitCondition::Appears(_) | WaitCondition::Gone(_) => s
                .last
                .as_ref()
                .and_then(|last| last.header.app.as_ref())
                .map(|app| app.id.clone()),
            _ => None,
        };
        let hung = self.until_unanswering(on.as_deref());
        let began = Instant::now();
        let waited = {
            let waiting = Box::pin(self.wait_on(s, &condition, p));
            tokio::select! {
                biased;
                heard = hung => Err(heard),
                result = waiting => Ok(result),
            }
        };
        let mut result = match waited {
            Ok(result) => result?,
            Err((app, what)) => {
                s.unsure = true;
                let heard = Crashed {
                    app: app.clone(),
                    what: what.clone(),
                    not_responding: true,
                    earlier: false,
                };
                self.said(&heard, Instant::now());
                self.stuck = Some(heard);
                return Err(Error::Refused {
                    detail: format!("{app} {STOPPED_ANSWERING} while this waited: {what}"),
                });
            }
        };
        if let Some(app) = on.as_deref().filter(|_| result.crashed.is_none()) {
            let left = result
                .observation
                .header
                .app
                .as_ref()
                .is_none_or(|now| now.id != app);
            result.crashed = self.crashed_in_wait(app, left, began).await;
        }
        step["summary"] = json!(match condition {
            WaitCondition::Log(_) => "a log line matched".to_string(),
            WaitCondition::Notification(_) => "a notification matched".to_string(),
            WaitCondition::Human(ref h) => format!("a person did: {}", h.what),
            _ => result.summary.clone(),
        });
        s.journal.push(step);
        Ok(result)
    }

    async fn wait_on(
        &mut self,
        s: &mut Session,
        condition: &WaitCondition,
        p: WaitParams,
    ) -> Result<ActionResult, Error> {
        match *condition {
            WaitCondition::Settled(_) => self.wait_settled(s, p).await,
            WaitCondition::Appears(ref t) => self.wait_for(s, t, true, p.timeout_ms).await,
            WaitCondition::Gone(ref t) => self.wait_for(s, t, false, p.timeout_ms).await,
            WaitCondition::Human(ref h) => self.wait_human(s, h, p.timeout_ms).await,
            WaitCondition::Vpn(state) => self.wait_vpn(s, state, p.timeout_ms).await,
            WaitCondition::Log(ref l) => {
                self.wait_log(s, &l.pattern, l.app.as_deref(), p.timeout_ms)
                    .await
            }
            WaitCondition::Notification(ref n) => {
                self.wait_notification(s, &n.pattern, n.app.as_deref(), p.timeout_ms)
                    .await
            }
            WaitCondition::Request(ref text) => self.wait_request(s, text, p.timeout_ms).await,
        }
    }

    /// The reply of a wait that is not about the screen: the summary, and the header of the screen as it is now.
    pub(super) async fn waited(
        &mut self,
        s: &mut Session,
        summary: String,
    ) -> Result<ActionResult, Error> {
        let rendered = self.fresh(s).await?;
        Ok(ActionResult {
            rows: Vec::new(),
            fields: Vec::new(),
            stopped: None,
            at: None,
            path: Vec::new(),
            typed_into: None,
            set_refs: Vec::new(),
            nochange: None,
            unchanged_repeats: None,
            untouched: None,
            moving: false,
            crashed: None,
            animating: Vec::new(),
            ok: true,
            summary,
            via: None,
            verified: None,
            unverified: None,
            settled: false,
            settle_ms: 0,
            changed: false,
            woke: false,
            unlocked: false,
            dismissed: Vec::new(),
            observation: Observation {
                header: rendered.header.clone(),
                text: String::new(),
                kind: Kind::Diff,
                changed: false,
                settled: false,
                settle_ms: 0,
                still_changing: None,
                loading: false,
                elements: None,
                capture: None,
                empty: false,
                layout: None,
            },
        })
    }

    /// Waits until a VPN network is up or down, reading the platform's connectivity state once a second: the shell
    /// has no way to be told when it changes.
    /// Waits for a request whose shown path holds `text` to finish, counting the ones that finished since the
    /// session's last action began, and answers with its line (decision D216).
    pub(super) async fn wait_request(
        &mut self,
        s: &mut Session,
        text: &str,
        timeout_ms: Option<u64>,
    ) -> Result<ActionResult, Error> {
        let Some(log) = self.device()?.requests() else {
            return Err(Error::Unsupported {
                op: Op::Page,
                reason: "this device's requests cannot be seen; on Android, those of a page in Chrome or in a debug build's web view can, and on the iOS Simulator those of an app launched with `net`",
            });
        };
        let since = s.acted_at.map_or_else(Instant::now, |at| self.base + at);
        let instead = self.paths_hidden(s).then_some(HIDDEN);
        let timeout = timeout_ms.map_or(Config::action().timeout, Duration::from_millis);
        let started = Instant::now();
        let mut changes = log.watch();
        loop {
            changes.borrow_and_update();
            let seen = log.since(since);
            let now = Instant::now();
            if let Some(line) = seen
                .iter()
                .filter(|r| r.finished())
                .filter(|r| requests::shown(&r.url, &r.page).is_some_and(|p| p.contains(text)))
                .find_map(|r| r.line_as(instead, now))
            {
                return self.waited(s, line).await;
            }
            let left = timeout.saturating_sub(started.elapsed());
            if left.is_zero() || tokio::time::timeout(left, changes.changed()).await.is_err() {
                let seen = log.since(since);
                let now = Instant::now();
                let running = seen
                    .iter()
                    .filter(|r| requests::shown(&r.url, &r.page).is_some_and(|p| p.contains(text)))
                    .find_map(|r| r.line_as(instead, now));
                let seen = match (running, seen.len()) {
                    (Some(line), _) => line,
                    (None, 0) if self.device()?.watches_launches() => "no request was seen since the last action: on an iOS Simulator and on an iPhone connected by the cable, requests are seen from an app launched with `net` (`launch <app> --net`); an iPhone does not show HTTP/3 (QUIC)".to_string(),
                    (None, 0) => "no request was seen since the last action: requests are seen from a page in Chrome or in a debug build's web view".to_string(),
                    (None, 1) => "1 other request was seen since the last action".to_string(),
                    (None, n) => format!("{n} other requests were seen since the last action"),
                };
                return Err(Error::Timeout {
                    waited_ms: started.elapsed().as_millis() as u32,
                    condition: format!("a request to \"{text}\" to finish; {seen}"),
                });
            }
        }
    }

    pub(super) async fn wait_vpn(
        &mut self,
        s: &mut Session,
        want: VpnState,
        timeout_ms: Option<u64>,
    ) -> Result<ActionResult, Error> {
        let device = self.device()?;
        let timeout = timeout_ms.map_or(Config::action().timeout, Duration::from_millis);
        let started = Instant::now();
        let up = want == VpnState::Up;
        loop {
            let view = device.network().await?;
            let listed = !view.missing.iter().any(|m| m == "networks");
            if listed && view.vpn_up() == up {
                let owner = view
                    .networks
                    .iter()
                    .find_map(|n| n.owner.clone())
                    .map(|o| format!(" ({o})"))
                    .unwrap_or_default();
                let summary = if up {
                    format!("a VPN is up{owner}")
                } else {
                    "no VPN is up".to_string()
                };
                return self.waited(s, summary).await;
            }
            let left = timeout.saturating_sub(started.elapsed());
            if left.is_zero() {
                return Err(Error::Timeout {
                    waited_ms: started.elapsed().as_millis() as u32,
                    condition: format!(
                        "the VPN to be {}; last seen: {}",
                        if up { "up" } else { "down" },
                        if listed {
                            view.brief()
                        } else {
                            "a connectivity dump that did not list the networks".into()
                        }
                    ),
                });
            }
            tokio::time::sleep(left.min(VPN_POLL)).await;
        }
    }

    /// The name to show for each package: the app's own where it has one to launch by.
    pub(super) async fn app_names(
        &mut self,
        device: &dyn Device,
    ) -> std::collections::HashMap<String, String> {
        let kept = self.apps.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let apps = match kept {
            Some(apps) => apps,
            None => {
                let listed = device.apps().await.unwrap_or_default();
                *self.apps.lock().unwrap_or_else(|e| e.into_inner()) = Some(listed.clone());
                listed
            }
        };
        apps.into_iter().map(|a| (a.id.0, a.name)).collect()
    }

    /// The package `query` names: an app by name or id, or a package that has nothing to launch (the system's own).
    pub(super) async fn notice_package(
        &mut self,
        device: &dyn Device,
        query: &str,
    ) -> Result<String, Error> {
        match self.app_named(device, query).await {
            Ok(app) => Ok(app.id.0),
            Err(Error::NoApp { .. }) if reads_as_package(query) || query.contains('.') => {
                Ok(query.to_string())
            }
            Err(e) => Err(e),
        }
    }

    /// The notifications the device shows, newest first, a line each (decision D117).
    pub(super) async fn notifications(&mut self, p: NotificationsParams) -> Result<Value, Error> {
        let device = self.device()?;
        let seen = device.notifications().await?;
        let package = match &p.app {
            Some(query) => Some(self.notice_package(&*device, query).await?),
            None => None,
        };
        let names = self.app_names(&*device).await;
        let name = |package: &String| names.get(package).unwrap_or(package).clone();
        if let Some(w) = package.as_deref().and_then(|p| seen.withholds(p)) {
            return Err(Error::Refused {
                detail: w.why(&name(&w.package)),
            });
        }
        let limit = p.limit.unwrap_or(NOTICES_LISTED) as usize;
        let of: Vec<_> = seen
            .notices
            .iter()
            .filter(|n| package.as_ref().is_none_or(|p| &n.package == p))
            .collect();
        let withheld = seen
            .withheld
            .iter()
            .filter(|_| package.is_none())
            .map(|w| w.why(&name(&w.package)));
        let lines: Vec<String> = of
            .iter()
            .take(limit)
            .map(|n| n.line(&name(&n.package), seen.now_ms))
            .chain(withheld)
            .collect();
        Ok(json!({"lines": lines, "more": of.len().saturating_sub(limit)}))
    }

    /// Waits for a notification posted since the session's last action, or since now when it has done none, whose
    /// title or text holds one of the `|`-separated words of `pattern` (any, when `pattern` is empty and `app` is
    /// given). One that was up before then is not an answer to what the agent just did.
    pub(super) async fn wait_notification(
        &mut self,
        s: &mut Session,
        pattern: &str,
        app: Option<&str>,
        timeout_ms: Option<u64>,
    ) -> Result<ActionResult, Error> {
        let device = self.device()?;
        let words: Vec<String> = pattern
            .split('|')
            .filter(|p| !p.is_empty())
            .map(String::from)
            .collect();
        if words.is_empty() && app.is_none() {
            return Err(Error::Refused {
                detail: "wait notification: needs the text to look for, or an app".into(),
            });
        }
        let package = match app {
            Some(query) => Some(self.notice_package(&*device, query).await?),
            None => None,
        };
        let timeout = timeout_ms.map_or(Config::action().timeout, Duration::from_millis);
        let back = s
            .acted_at
            .map_or(Duration::ZERO, |at| self.now().saturating_sub(at))
            .min(NOTICE_LOOK_BACK);
        let started = Instant::now();
        let mut from = None;
        loop {
            let seen = device.notifications().await?;
            if let Some(w) = package.as_deref().and_then(|p| seen.withholds(p)) {
                let names = self.app_names(&*device).await;
                return Err(Error::Refused {
                    detail: w.why(names.get(&w.package).unwrap_or(&w.package)),
                });
            }
            let from = *from.get_or_insert(seen.now_ms.saturating_sub(back.as_millis() as u64));
            let found = seen.notices.iter().find(|n| {
                n.posted_ms >= from
                    && package.as_ref().is_none_or(|p| &n.package == p)
                    && (words.is_empty() || n.holds(&words))
            });
            if let Some(n) = found {
                let names = self.app_names(&*device).await;
                let name = names.get(&n.package).unwrap_or(&n.package).clone();
                let line = n.line(&name, seen.now_ms);
                let mut done = self
                    .waited(s, format!("a notification from {name} is up"))
                    .await?;
                done.rows = vec![line];
                return Ok(done);
            }
            let left = timeout.saturating_sub(started.elapsed());
            if left.is_zero() {
                return Err(Error::Timeout {
                    waited_ms: started.elapsed().as_millis() as u32,
                    condition: format!(
                        "a new notification{}{}; {} up, none new that matched{}",
                        if words.is_empty() {
                            String::new()
                        } else {
                            format!(" with {}", phonedriver_core::render::quote(pattern))
                        },
                        app.map(|a| format!(" from {a}")).unwrap_or_default(),
                        match seen.notices.len() {
                            1 => "1 is".to_string(),
                            n => format!("{n} are"),
                        },
                        match seen.withheld.len() {
                            0 => String::new(),
                            n => format!(
                                "; the words of {n} more apps' notifications are withheld, which `notifications` names"
                            ),
                        }
                    ),
                });
            }
            tokio::time::sleep(left.min(NOTICE_POLL)).await;
        }
    }

    /// Waits for a log line written from now on that holds one of the `|`-separated words of `pattern`.
    pub(super) async fn wait_log(
        &mut self,
        s: &mut Session,
        pattern: &str,
        app: Option<&str>,
        timeout_ms: Option<u64>,
    ) -> Result<ActionResult, Error> {
        let device = self.device()?;
        let patterns: Vec<String> = pattern
            .split('|')
            .filter(|p| !p.is_empty())
            .map(String::from)
            .collect();
        if patterns.is_empty() {
            return Err(Error::Refused {
                detail: "wait log: needs the text to look for in a log line".into(),
            });
        }
        let app = match app {
            Some(name) => Some(self.find_app(&device.apps().await?, name)?.id.clone()),
            None => None,
        };
        let timeout = timeout_ms.map_or(Config::action().timeout, Duration::from_millis);
        let started = Instant::now();
        let got = tokio::time::timeout(
            timeout + Duration::from_secs(5),
            device.log_wait(&LogWait {
                app,
                patterns,
                timeout,
            }),
        )
        .await
        .map_err(|_| Error::Timeout {
            waited_ms: started.elapsed().as_millis() as u32,
            condition: format!("a log line with \"{pattern}\""),
        })??;
        match got.line {
            Some(line) => {
                let line: String = self
                    .secrets
                    .masked(&line)
                    .chars()
                    .take(LOG_LINE_CHARS)
                    .collect();
                self.waited(s, format!("log line: {}", one_line(&line)))
                    .await
            }
            None => Err(Error::Timeout {
                waited_ms: started.elapsed().as_millis() as u32,
                condition: format!(
                    "a log line with \"{pattern}\" ({})",
                    match got.seen {
                        0 => "no line arrived".to_string(),
                        1 => "1 line arrived, it did not match".to_string(),
                        n => format!("{n} lines arrived, none matched"),
                    }
                ),
            }),
        }
    }

    /// Waits until the target is on screen (or gone). The tree is read once at the start and then once after each
    /// window change or frame that moved enough pixels, never on a timer: apps' own content-change events are not
    /// subscribed (architecture 4.6), pixels are the signal. A target that appears is read at the change itself, and
    /// the changes behind it at the end of one pause, so that a burst is read once and its last change is still read.
    /// The one read that is not a signal's is owed to a read at a change's leading edge that found nothing: the tree
    /// can land after the frame that announced it, and that read is at the pause the change would have been given.
    pub(super) async fn wait_for(
        &mut self,
        s: &mut Session,
        target: &Target,
        present: bool,
        timeout_ms: Option<u64>,
    ) -> Result<ActionResult, Error> {
        let device = self.device()?;
        self.unobserved = None;
        let timeout = timeout_ms.map_or(Config::action().timeout, Duration::from_millis);
        let started = Instant::now();
        let deadline = started + timeout;
        let mut reads = 0u32;
        let mut last_read = false;
        let mut began = None;
        // The instant a further read is owed even with no change: set when the read just made was at a change's
        // leading edge, cleared by the read it pays for. Nothing else in this loop reads on a timer.
        let mut owed = None;
        loop {
            let tree = device.tree().await?;
            reads += 1;
            let front = taken::front(&tree, self.screen_size());
            let began = began.get_or_insert_with(|| front.clone());
            let mut rendered = self.build(s, &tree, None);
            let found = matches!(
                s.seek(target, &rendered, None, true),
                Ok(_) | Err(Error::Ambiguous { .. })
            );
            if found == present {
                self.read_checkboxes(&mut rendered, s.last.as_ref()).await?;
                let (kind, text) = answer(s, &rendered);
                let changed = kind == Kind::Full || !text.is_empty();
                let what = describe(target);
                let summary = format!(
                    "{what} {} after {reads} tree read{}",
                    if present { "appeared" } else { "is gone" },
                    if reads == 1 { "" } else { "s" }
                );
                let observation = Observation {
                    header: rendered.header.clone(),
                    text,
                    kind,
                    changed,
                    settled: false,
                    settle_ms: 0,
                    still_changing: None,
                    loading: rendered.busy(),
                    elements: None,
                    capture: None,
                    empty: false,
                    layout: None,
                };
                s.set_last(Some(rendered));
                return Ok(ActionResult {
                    rows: Vec::new(),
                    fields: Vec::new(),
                    stopped: None,
                    at: None,
                    path: Vec::new(),
                    typed_into: None,
                    set_refs: Vec::new(),
                    nochange: None,
                    unchanged_repeats: None,
                    untouched: None,
                    moving: false,
                    crashed: None,
                    animating: Vec::new(),
                    ok: true,
                    summary,
                    via: None,
                    verified: None,
                    unverified: None,
                    settled: false,
                    settle_ms: 0,
                    changed,
                    woke: false,
                    unlocked: false,
                    dismissed: Vec::new(),
                    observation,
                });
            }
            if last_read {
                let took = (front.package.is_some()
                    && began.package.is_some()
                    && (front.package != began.package || front.call != began.call))
                    .then(|| {
                        let kind = if front.call { Took::Call } else { Took::App };
                        format!("; {}", self.took_words(kind, front.package.as_deref()))
                    });
                let waited_ms = started.elapsed().as_millis() as u32;
                let app = s.last.as_ref().and_then(|last| last.header.app.as_ref());
                let crashed = match app.map(|app| app.id.clone()) {
                    Some(app) => {
                        let left = front.package.as_deref() != Some(app.as_str());
                        self.crashed_in_wait(&app, left, started).await
                    }
                    None => None,
                };
                self.owed = crashed;
                return Err(Error::Timeout {
                    waited_ms,
                    condition: format!(
                        "{} to {}{}",
                        describe(target),
                        if present { "appear" } else { "be gone" },
                        took.unwrap_or_default()
                    ),
                });
            }
            let now = Instant::now();
            let left = deadline.saturating_duration_since(now);
            let next = match present {
                true => {
                    tokio::time::timeout(left, self.next_change_leading(now + WAIT_DEBOUNCE, owed))
                        .await
                        .ok()
                }
                false => tokio::time::timeout(left, self.next_change())
                    .await
                    .ok()
                    .map(|()| None),
            };
            match next {
                Some(at) => owed = at,
                None => last_read = true,
            }
        }
    }

    /// Whether a wait for a target reads on this signal: a window change, a frame that moved more than
    /// `first_change_area`, or a change the event channel dropped, which `absorb` takes as a window change since it
    /// cannot say when the burst it dropped began. A frame the actor turns down (one shown before the action began) is
    /// not one. Every signal a wait takes goes through `absorb`, so the actor sees what it sees when it is idle.
    fn reads_on(&mut self, sig: Signal, at: Duration) -> bool {
        match self.absorb(sig, at) {
            Some(Input::WindowChanged) => true,
            Some(Input::Frame {
                changed_area_pt2, ..
            }) => changed_area_pt2 > Config::action().first_change_area,
            None => false,
        }
    }

    /// Returns after a window change or a frame with a real change, once the burst that carried it has paused, or
    /// as soon as the connection goes, so that the read that follows finds it gone (decision D821).
    pub(super) async fn next_change(&mut self) {
        loop {
            let sig = next_signal(&mut self.live).await;
            if matches!(sig, Signal::Gone) {
                self.absorb(sig, self.now());
                return;
            }
            if self.reads_on(sig, self.now()) {
                tokio::time::sleep(WAIT_DEBOUNCE).await;
                return;
            }
        }
    }

    /// Returns once a further read of a wait that looks for a target is due: at once on the leading edge of a window
    /// change or a frame with a real change, and, when the wait before began under `WAIT_DEBOUNCE` ago, at the end of
    /// that pause — it sleeps out the rest of it rather than taking the changes in it, so that the read finds the
    /// screen the burst left. A change the event channel dropped keeps the whole pause, and a connection that goes is
    /// read at once (decision D821).
    ///
    /// A read at the leading edge is given one more at `WAIT_DEBOUNCE` after its change, which this returns: the tree
    /// can land after the frame that announced it, and a lone frame whose tree comes 40 ms later would otherwise be
    /// waited for to the deadline, where the read at the end of that pause used to find it. `owed` is the instant of
    /// that read, which is returned at even when nothing else changes; the read it pays for owes nothing, so the wait
    /// reads once for it and never once a pause (the caller's deadline still bounds the whole wait).
    async fn next_change_leading(
        &mut self,
        due: Instant,
        owed: Option<Instant>,
    ) -> Option<Instant> {
        loop {
            let owed_at = owed.unwrap_or(due);
            let heard: Option<Signal> = tokio::select! {
                biased;
                sig = next_signal(&mut self.live) => Some(sig),
                () = tokio::time::sleep_until(owed_at), if owed.is_some() => None,
            };
            let sig = heard?;
            if matches!(sig, Signal::Gone) {
                self.absorb(sig, self.now());
                return None;
            }
            let dropped = matches!(sig, Signal::Lost);
            let at = Instant::now();
            if !self.reads_on(sig, self.now()) {
                continue;
            }
            let pause = match dropped {
                true => WAIT_DEBOUNCE,
                false => due.saturating_duration_since(at),
            };
            if pause.is_zero() {
                return Some(at + WAIT_DEBOUNCE);
            }
            tokio::time::sleep(pause).await;
            return None;
        }
    }

    /// Hands the phone to a person (decision D165): tells them what to do, reads the screen when it changes and sends
    /// the device nothing, so their touches never race with ours, until `until` holds, or, with no `until`, until the
    /// screen is another one and has been still for `HANDOFF_QUIET`. What the person typed into a password, code or
    /// card-code field is masked in the reply and from then on.
    pub(super) async fn wait_human(
        &mut self,
        s: &mut Session,
        h: &HumanCondition,
        timeout_ms: Option<u64>,
    ) -> Result<ActionResult, Error> {
        let device = self.device()?;
        self.unobserved = None;
        let timeout = Duration::from_millis(timeout_ms.unwrap_or(HANDOFF_TIMEOUT_MS));
        let started = Instant::now();
        let deadline = started + timeout;
        let tree = device.tree().await?;
        let start = self.build(s, &tree, None);
        let holds = |s: &mut Session, now: &Rendered| match &h.until {
            Some(until) => {
                let (Until::Appears(t) | Until::Gone(t)) = until;
                let found = matches!(
                    s.seek(t, now, None, true),
                    Ok(_) | Err(Error::Ambiguous { .. })
                );
                found == matches!(until, Until::Appears(_))
            }
            None => matches!(diff(&start, now), DiffOrFull::Full) && !now.loading(),
        };
        if let (Some(until), true) = (&h.until, holds(s, &start)) {
            let (Until::Appears(t) | Until::Gone(t)) = until;
            let was = match until {
                Until::Appears(_) => "on screen",
                Until::Gone(_) => "gone",
            };
            return self
                .handed_back(
                    s,
                    start,
                    format!("no person was needed: {} was already {was}", describe(t)),
                )
                .await;
        }
        let need = format!("human {}", h.what);
        self.notices.tell(&self.id, need.clone(), h.what.clone());
        crate::daemon::progress::say(format!(
            "{}{}",
            crate::client::HANDOFF_LINE,
            self.notices.masked(&h.what)
        ));
        let mut last_read = false;
        let found = loop {
            let tree = device.tree().await?;
            let now = self.build(s, &tree, None);
            if holds(s, &now) {
                let quiet = HANDOFF_QUIET.min(deadline.saturating_duration_since(Instant::now()));
                if h.until.is_some()
                    || (tokio::time::timeout(quiet, self.next_change())
                        .await
                        .is_err()
                        && quiet == HANDOFF_QUIET)
                {
                    break Some(now);
                }
            } else if last_read {
                break None;
            } else {
                let left = deadline.saturating_duration_since(Instant::now());
                if tokio::time::timeout(left, self.next_change())
                    .await
                    .is_err()
                {
                    last_read = true;
                }
                continue;
            }
            if Instant::now() >= deadline {
                break None;
            }
        };
        self.notices.notifier.done(&self.id, &need);
        match found {
            Some(now) => {
                let took = started.elapsed();
                self.handed_back(s, now, format!("a person finished · {}", lasted(took)))
                    .await
            }
            None => Err(Error::Timeout {
                waited_ms: started.elapsed().as_millis() as u32,
                condition: format!(
                    "a person to finish: {} ({})",
                    h.what,
                    match &h.until {
                        Some(Until::Appears(t)) =>
                            format!("the screen did not show {}", describe(t)),
                        Some(Until::Gone(t)) => format!("{} was still on screen", describe(t)),
                        None => "the screen did not go to another one and stay still".to_string(),
                    }
                ),
            }),
        }
    }

    /// The reply of a handoff: the screen as the person left it, settled as an action's is, with what they typed into
    /// a secret field masked and remembered so that no later reply shows it either.
    async fn handed_back(
        &mut self,
        s: &mut Session,
        mut now: Rendered,
        summary: String,
    ) -> Result<ActionResult, Error> {
        self.secrets.with(typed_secrets(&mut now));
        let (cfg, from) = self.observe(Config::snapshot(), None);
        let st = self.settle(cfg, from).await;
        let (settled, settle_ms, still_changing) = match st {
            State::Done {
                settled,
                elapsed,
                still_changing,
                ..
            } => (settled, elapsed.as_millis() as u32, still_changing),
            State::Waiting => (true, 0, None),
        };
        let (kind, text) = answer(s, &now);
        let changed = kind == Kind::Full || !text.is_empty();
        let observation = Observation {
            header: now.header.clone(),
            text,
            kind,
            changed,
            settled,
            settle_ms,
            still_changing,
            loading: now.busy(),
            elements: None,
            capture: None,
            empty: false,
            layout: None,
        };
        s.set_last(Some(now));
        Ok(ActionResult {
            rows: Vec::new(),
            fields: Vec::new(),
            stopped: None,
            animating: Vec::new(),
            at: None,
            path: Vec::new(),
            typed_into: None,
            set_refs: Vec::new(),
            nochange: None,
            unchanged_repeats: None,
            untouched: None,
            moving: false,
            crashed: None,
            ok: true,
            summary,
            via: None,
            verified: None,
            unverified: None,
            settled,
            settle_ms,
            changed,
            woke: false,
            unlocked: false,
            dismissed: Vec::new(),
            observation,
        })
    }

    pub(super) async fn wait_settled(
        &mut self,
        s: &mut Session,
        p: WaitParams,
    ) -> Result<ActionResult, Error> {
        let mut cfg = Config::snapshot();
        let timeout = p
            .timeout_ms
            .map_or(Config::action().timeout, Duration::from_millis);
        cfg.timeout = timeout;
        let (cfg, started) = self.observe(cfg, p.expect_change_ms);
        let st = self.settle(cfg, started).await;
        if let State::Done {
            settled: false,
            elapsed,
            still_changing,
            ..
        } = st
        {
            return Err(Error::NotSettled {
                waited_ms: elapsed.as_millis() as u32,
                still_changing: still_changing.unwrap_or_else(zero),
            });
        }
        let tree = self.device()?.tree().await?;
        let mut rendered = self.build(s, &tree, Some(settle_line(st)));
        self.read_checkboxes(&mut rendered, s.last.as_ref()).await?;
        let (kind, text) = answer(s, &rendered);
        let changed = kind == Kind::Full || !text.is_empty();
        let ms = match st {
            State::Done { elapsed, .. } => elapsed.as_millis() as u32,
            State::Waiting => 0,
        };
        let observation = Observation {
            header: rendered.header.clone(),
            text,
            kind,
            changed,
            settled: true,
            settle_ms: ms,
            still_changing: None,
            loading: rendered.busy(),
            elements: None,
            capture: None,
            empty: false,
            layout: None,
        };
        s.set_last(Some(rendered));
        Ok(ActionResult {
            rows: Vec::new(),
            fields: Vec::new(),
            stopped: None,
            at: None,
            path: Vec::new(),
            typed_into: None,
            set_refs: Vec::new(),
            nochange: None,
            unchanged_repeats: None,
            untouched: None,
            moving: false,
            crashed: None,
            animating: Vec::new(),
            ok: true,
            summary: "screen settled".into(),
            via: None,
            verified: None,
            unverified: None,
            settled: true,
            settle_ms: ms,
            changed,
            woke: false,
            unlocked: false,
            dismissed: Vec::new(),
            observation,
        })
    }
}

/// `42s`, or `1m 12s` from a minute on.
fn lasted(d: Duration) -> String {
    let s = d.as_secs();
    if s < 60 {
        format!("{s}s")
    } else {
        format!("{}m {}s", s / 60, s % 60)
    }
}

/// Masks what a person left in a password, code or card-code field and returns it, for the daemon to remember as a
/// secret (decisions D165, D209).
pub(super) fn typed_secrets(now: &mut Rendered) -> Vec<String> {
    let mut kept = Vec::new();
    for e in &mut now.elements {
        let typed = e
            .value
            .as_deref()
            .filter(|v| !v.is_empty() && v.chars().any(|c| !matches!(c, '•' | '●' | '*' | '·')));
        if let (Some(typed), Some(_)) = (typed, secret_field::kind(e)) {
            kept.push(typed.to_string());
            e.value = Some(crate::daemon::secrets::MASK.to_string());
        }
    }
    kept
}
