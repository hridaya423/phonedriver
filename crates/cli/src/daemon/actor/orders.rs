use phonedriver_core::orders::{self, Order};

use super::*;
use crate::wire::Dismissed;

const MOST: usize = 3;

pub(super) struct Standing {
    pub orders: Vec<Order>,
    pub page: bool,
    pub next: Option<Target>,
    pub baseline: Option<Rendered>,
    pub approval: Option<Approval>,
    pub approved: Option<Approved>,
    pub ask: Vec<Category>,
    pub timeout_ms: Option<u64>,
}

impl Standing {
    pub fn of(p: &ActParams, leaves: bool, baseline: Option<Rendered>) -> Result<Standing, Error> {
        let orders = Order::parse_all(&p.expect).map_err(|detail| Error::Refused { detail })?;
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

fn said(done: &[Dismissed], ran_out: bool, failed: Option<String>) -> String {
    let mut out = String::new();
    let mut last = "";
    for d in done {
        if d.did != last {
            if !out.is_empty() {
                out.push_str(", ");
            }
            out.push_str(&d.did);
            out.push(' ');
            last = &d.did;
        } else {
            out.push_str(", ");
        }
        out.push_str(&quote(&d.label));
    }
    if !out.is_empty() {
        out.push_str(" (standing orders)");
    }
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
        let mut done: Vec<Dismissed> = Vec::new();
        let (mut ran_out, mut failed) = (false, None);
        let mut latest: Option<ActionResult> = None;
        loop {
            let (tree, nodes, now) = self.read_for_orders(s).await?;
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
            match self.act_now(s, tap).await {
                Ok(r) => {
                    done.push(Dismissed {
                        label: pick.label,
                        did: pick.did.to_string(),
                    });
                    latest = Some(r);
                }
                Err(e @ (Error::NeedsApproval { .. } | Error::DeviceGone { .. })) => return Err(e),
                Err(e) => {
                    failed = Some(format!(
                        "the order to tap {} failed: {e}",
                        quote(&pick.label)
                    ));
                    break;
                }
            }
        }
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

    /// The reply's observation is against what the agent last saw before the call, not against the interruption the
    /// call dealt with in between.
    fn rebase(&self, s: &Session, baseline: Option<&Rendered>, result: &mut ActionResult) {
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
