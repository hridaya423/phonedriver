use phonedriver_core::alert::AlertLine;
use phonedriver_core::orders::{self, Order};

use super::*;
use crate::wire::Dismissed;

const MOST: usize = 3;
/// A SpringBoard alert that was still coming up took no tap: of three taps under `alerts:deny` on Calendar's two
/// permission alerts one closed an alert (iOS 26.5 Simulator, decision D970).
const ALERT_TAPS: usize = 3;
const ALERT_PAUSE: Duration = Duration::from_millis(600);

pub(super) struct Standing {
    pub orders: Vec<Order>,
    pub page: bool,
    pub next: Option<Target>,
    pub baseline: Option<Rendered>,
    pub approval: Option<Approval>,
    pub approved: Option<Box<Approved>>,
    pub ask: Vec<Category>,
    pub timeout_ms: Option<u64>,
}

impl Standing {
    pub fn of(p: &ActParams, leaves: bool, baseline: Option<Rendered>) -> Result<Standing, Error> {
        let mut orders = Order::parse_all(&p.expect).map_err(|detail| Error::Refused { detail })?;
        orders.retain(|o| !matches!(o, Order::Net | Order::Perf));
        Ok(Standing {
            orders: if p.settle { orders } else { Vec::new() },
            page: leaves,
            next: p.next.as_ref().map(|n| n.target.clone()),
            baseline,
            approval: p.approval,
            approved: p.approved.clone(),
            ask: p.ask.clone(),
            timeout_ms: p.timeout_ms,
        })
    }
}

struct Dismissals {
    done: Vec<Dismissed>,
    ran_out: bool,
    failed: Option<String>,
    latest: Option<ActionResult>,
}

fn still_up(label: &str, alert: &AlertLine, taps: usize) -> String {
    format!(
        "{} on {} did not close the alert: {} is still up",
        phonedriver_core::render::plural(taps as u64, "tap"),
        quote(label),
        quote(alert.title.as_deref().unwrap_or(&alert.package))
    )
}

fn said(done: &[Dismissed], ran_out: bool, failed: Option<String>) -> String {
    let mut out = Dismissed::phrase(done);
    if ran_out {
        out.push_str(&format!(" · orders ran out after {MOST}"));
    }
    if let Some(why) = failed {
        out.push_str(&format!(" · {why}"));
    }
    out
}

impl Actor {
    async fn read_for_orders(
        &mut self,
        s: &mut Session,
    ) -> Result<(RawTree, Vec<phonedriver_core::prune::Node>, Rendered), Error> {
        let tree = self.device()?.tree().await?;
        let now = self.build(s, &tree, None);
        let nodes = prune(&tree);
        Ok((tree, nodes, now))
    }

    pub(super) async fn obey(
        &mut self,
        s: &mut Session,
        mut result: ActionResult,
        st: Standing,
    ) -> Result<ActionResult, Error> {
        if st.orders.is_empty() {
            return Ok(result);
        }
        let Dismissals {
            done,
            ran_out,
            failed,
            latest,
        } = self.dismiss_all(s, &st).await?;
        let note = said(&done, ran_out, failed);
        if note.is_empty() {
            return Ok(result);
        }
        result.summary = format!("{} · {}", result.summary, note.trim_start_matches(" · "));
        if let Some(r) = latest {
            result.dismissed = done;
            result.settled = r.settled;
            result.settle_ms = result.settle_ms.saturating_add(r.settle_ms);
            result.changed = true;
            result.observation = r.observation;
            self.rebase(s, st.baseline.as_ref(), &mut result);
        }
        Ok(result)
    }

    /// A step of a chain that began with a cold launch did not find its target: the app may still be on its
    /// spinner, or a first-run page that came up after the launch settled may be in the way. A spinner is waited out
    /// (`LOADING_WAIT`), the orders run with the page rule, and when the spinner ended or an order fired the step is
    /// sent again, its summary led by the dismissals (D177). `None` when neither happened.
    pub(super) async fn late_page(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        target: Target,
    ) -> Result<Option<ActionResult>, Error> {
        let since = Instant::now();
        let mut spun = false;
        while self.device()?.tree().await?.loading() && since.elapsed() < LOADING_WAIT {
            spun = true;
            tokio::time::sleep(TREE_STEP).await;
        }
        let mut st = Standing::of(params, true, s.last.clone())?;
        st.next = Some(target);
        let Dismissals {
            done,
            ran_out,
            failed,
            latest,
        } = self.dismiss_all(s, &st).await?;
        if latest.is_none() && !spun {
            return Ok(None);
        }
        let note = said(&done, ran_out, failed);
        let mut r = self.act(s, params.clone()).await?;
        if !note.is_empty() {
            r.summary = format!("{note}, then {}", r.summary);
        }
        let mut all = done;
        all.append(&mut r.dismissed);
        r.dismissed = all;
        Ok(Some(r))
    }

    /// Answers what is in front of `target` as `params` orders, with the page rule as `page` says, and says what was
    /// done.
    pub(super) async fn clear_way(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        target: Target,
        page: bool,
    ) -> Result<Option<String>, Error> {
        let mut st = Standing::of(params, page, s.last.clone())?;
        st.next = Some(target);
        let Dismissals {
            done,
            ran_out,
            failed,
            ..
        } = self.dismiss_all(s, &st).await?;
        let note = said(&done, ran_out, failed);
        Ok((!done.is_empty()).then(|| note.trim_start_matches(" · ").to_string()))
    }

    /// The orders run between two fields of a `set` as between two steps of a `batch`: the next field is the next
    /// target, and the page rule is off (D178). After a switch the `set` toggled (`toggled`) the look stays open for a
    /// window that comes up late, as a permission prompt does, up to `LATE_PROMPT_WAIT` (D196). The error of a
    /// dismissal tap stops the `set` there.
    pub(super) async fn between_fields(
        &mut self,
        s: &mut Session,
        st: &Standing,
        toggled: bool,
    ) -> Result<(Vec<Dismissed>, Option<ActionResult>), Error> {
        let mut looked = self.dismiss_all(s, st).await?;
        let until = Instant::now() + LATE_PROMPT_WAIT;
        while toggled && looked.done.is_empty() && looked.failed.is_none() && Instant::now() < until
        {
            tokio::time::sleep(TREE_STEP).await;
            looked = self.dismiss_all(s, st).await?;
        }
        let Dismissals {
            done,
            failed,
            latest,
            ..
        } = looked;
        match failed {
            Some(detail) => Err(Error::Refused { detail }),
            None => Ok((done, latest)),
        }
    }

    async fn dismiss_all(&mut self, s: &mut Session, st: &Standing) -> Result<Dismissals, Error> {
        let mut done: Vec<Dismissed> = Vec::new();
        let (mut ran_out, mut failed) = (false, None);
        let mut latest: Option<ActionResult> = None;
        let mut unclosed: Option<(AlertLine, usize, Dismissed)> = None;
        loop {
            let (tree, nodes, now) = self.read_for_orders(s).await?;
            if let Some((_, _, answer)) = unclosed.take_if(|(a, ..)| !now.header.alerts.contains(a))
            {
                done.push(answer);
            }
            let expected = st
                .next
                .as_ref()
                .and_then(|t| s.resolve(t, &now).ok())
                .and_then(|r| r.element)
                .map(|e| e.r#ref);
            let Some(pick) = orders::pick(
                &st.orders,
                &tree,
                &nodes,
                &now,
                self.screen_size(),
                st.page,
                expected,
            ) else {
                break;
            };
            if done.len() == MOST {
                ran_out = true;
                break;
            }
            let tap = ActParams {
                drawn: false,
                action: Action::Tap {
                    target: Target::Ref { r#ref: pick.r#ref },
                    count: None,
                    long: None,
                    select: None,
                },
                approval: st.approval,
                approved: st.approved.clone(),
                ask: st.ask.clone(),
                settle: true,
                timeout_ms: st.timeout_ms,
                expect_change_ms: None,
                secret_field_only: false,
                on: None,
                next: None,
                expect: Vec::new(),
            };
            self.guarded_out |= st.approval == Some(Approval::Autonomous);
            let alert = (pick.layer == orders::Layer::Alert)
                .then(|| now.header.alerts.first().cloned())
                .flatten();
            self.obeying = true;
            let sent = Box::pin(self.act_now(s, tap)).await;
            self.obeying = false;
            match sent {
                Ok(r) => {
                    latest = Some(r);
                    let answer = Dismissed {
                        label: pick.label,
                        did: pick.did.to_string(),
                    };
                    let up = match alert {
                        Some(a) => {
                            let after = self.read_for_orders(s).await?.2;
                            after.header.alerts.contains(&a).then_some(a)
                        }
                        None => None,
                    };
                    let Some(alert) = up else {
                        unclosed = None;
                        done.push(answer);
                        continue;
                    };
                    let taps = 1 + unclosed
                        .take()
                        .filter(|(a, ..)| *a == alert)
                        .map_or(0, |(_, taps, _)| taps);
                    if taps == ALERT_TAPS {
                        failed = Some(still_up(&answer.label, &alert, taps));
                        break;
                    }
                    unclosed = Some((alert, taps, answer));
                    tokio::time::sleep(ALERT_PAUSE).await;
                }
                Err(e @ (Error::NeedsApproval { .. } | Error::DeviceGone { .. })) => return Err(e),
                Err(e) => {
                    if let Some((a, _, answer)) = unclosed.take()
                        && !self.read_for_orders(s).await?.2.header.alerts.contains(&a)
                    {
                        done.push(answer);
                        continue;
                    }
                    failed = Some(format!(
                        "the order to tap {} failed: {e}",
                        quote(&pick.label)
                    ));
                    break;
                }
            }
        }
        if let Some((alert, _, answer)) = unclosed {
            failed.get_or_insert_with(|| still_up(&answer.label, &alert, 1));
        }
        Ok(Dismissals {
            done,
            ran_out,
            failed,
            latest,
        })
    }

    /// The reply's observation is against what the agent last saw before the call, not against the interruption the
    /// call dealt with in between.
    pub(super) fn rebase(
        &self,
        s: &Session,
        baseline: Option<&Rendered>,
        result: &mut ActionResult,
    ) {
        let Some(now) = &s.last else {
            return;
        };
        match baseline.map(|base| diff(base, now)) {
            Some(DiffOrFull::Diff(changes)) => {
                result.observation.kind = Kind::Diff;
                result.observation.text = DiffOrFull::Diff(changes).text(now);
            }
            _ => {
                result.observation.kind = Kind::Full;
                result.observation.text = now.text(&Filters::default()).unwrap_or_default();
            }
        }
    }
}
