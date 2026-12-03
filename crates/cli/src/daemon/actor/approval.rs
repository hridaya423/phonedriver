//! The approval guard's checks before a touch (decision D27).

use super::*;

impl Actor {
    /// An approval names the app its question was about (decision D560). With another app in front nothing is sent:
    /// not a tap on a button that reads the same there, and not a drag looking for the one that was approved.
    pub(super) async fn still_in_the_approved_app(
        &mut self,
        s: &mut Session,
        p: &ActParams,
    ) -> Result<(), Error> {
        let Some(Approved {
            label,
            app: Some(asked),
            ..
        }) = p
            .approved
            .as_deref()
            .filter(|_| matches!(p.approval, Some(Approval::Once | Approval::Session)))
        else {
            return Ok(());
        };
        match self.fresh(s).await?.header.app {
            Some(front) if front.id != *asked && front.name.as_ref() != Some(asked) => {
                Err(Error::Refused {
                    detail: format!(
                        "the person approved \"{label}\" in {asked}, and {} is in front now; nothing was sent",
                        front.name.unwrap_or(front.id)
                    ),
                })
            }
            _ => Ok(()),
        }
    }

    /// A tap on a button that spends money or cannot be undone needs the human's word (decision D27). A point is
    /// matched to the element under it on a fresh read; an element that takes no touch of its own counts as the row
    /// it sits in.
    pub(super) async fn guard_tap(
        &mut self,
        s: &mut Session,
        c: &Consent,
        target: &Target,
        found: Option<&Element>,
        at: Point,
    ) -> Result<Option<&'static str>, Error> {
        if self.obeying
            && let Some(e) = found
        {
            self.keep_to_the_order(s, e, at, &c.ask).await?;
        }
        if c.approval == Some(Approval::Autonomous) {
            self.still_aimed(s, &[at], found, true).await?;
            return Ok(None);
        }
        let button = match (found, target) {
            (Some(e), _) => {
                let now = self.screen_for_guard(s).await?;
                match now.index_of(e.r#ref) {
                    Some(i) => guard::receiver(&now, &now.elements[i], &c.ask)
                        .or_else(|| {
                            guard::lying_over(&now, i, at, &c.ask).filter(|_| !self.obeying)
                        })
                        .cloned(),
                    None => guard::guarded(e, &c.ask).map(|_| e.clone()),
                }
            }
            (None, Target::Point { .. }) => {
                let now = self.screen_for_guard(s).await?;
                guard::clicked(&now, at, &c.ask).cloned()
            }
            _ => None,
        };
        self.still_aimed(s, &[at], found, true).await?;
        self.guard_button(s, c, button).await
    }

    /// A standing order taps its own button or nothing: it is not sent where a payment or delete button may lie over
    /// it, so no order ends in a question about a button it did not name (decision D952).
    async fn keep_to_the_order(
        &mut self,
        s: &mut Session,
        e: &Element,
        at: Point,
        ask: &[Category],
    ) -> Result<(), Error> {
        let now = self.screen_for_guard(s).await?;
        let Some(i) = now.index_of(e.r#ref) else {
            return Ok(());
        };
        let Some(over) = guard::lying_over(&now, i, at, ask) else {
            return Ok(());
        };
        let screen = self.screen_size();
        let behind = match now.index_of(over.r#ref).and_then(|j| now.above(j, i)) {
            Some(above) => !above,
            None if screen.w <= screen.h => self
                .device()?
                .hit(at)
                .await?
                .is_some_and(|frame| now.hit_is(i, frame)),
            None => false,
        };
        if behind {
            return Ok(());
        }
        Err(Error::Refused {
            detail: format!(
                "\"{}\" may lie over @{}, and which is on top cannot be told, so nothing was tapped",
                over.label.as_deref().unwrap_or(over.role.name()),
                e.r#ref
            ),
        })
    }

    /// Every other touch a verb sends (decision D104): a finger that goes down and lifts on a guarded element, or a
    /// stroke along a "Slide to pay" track, commits it as a tap would. It is checked against a screen already in
    /// hand (`on`, or the session's last screen when it is sure), so an ordinary swipe costs no read; only a gesture
    /// shaped like a tap, or a drop, reads the screen when none is.
    pub(super) async fn guard_touch(
        &mut self,
        s: &mut Session,
        c: &Consent,
        g: &Gesture,
        drop: bool,
        on: Option<&Rendered>,
        start: Option<&Element>,
    ) -> Result<Option<&'static str>, Error> {
        if c.approval == Some(Approval::Autonomous) {
            self.still_aimed(s, &aim::path_of(g), start, false).await?;
            return Ok(None);
        }
        let known = on.or(s.last.as_ref().filter(|_| !s.unsure));
        let button = match known {
            Some(now) => guard::touched(now, g, drop, &c.ask).cloned(),
            None if start.is_some() && !drop => {
                start.filter(|e| guard::strokes(e, g, &c.ask)).cloned()
            }
            None if drop || guard::tap_like(g) => {
                let now = self.screen_for_guard(s).await?;
                guard::touched(&now, g, drop, &c.ask).cloned()
            }
            None => None,
        };
        self.still_aimed(s, &aim::path_of(g), start, false).await?;
        self.guard_button(s, c, button).await
    }

    pub(super) async fn screen_for_guard(&mut self, s: &mut Session) -> Result<Rendered, Error> {
        if let Some((read, view)) = &self.guard_view
            && self.now().saturating_sub(*read) < GUARD_VIEW_REUSE
            && self.reshaped.is_none_or(|t| t <= *read)
        {
            return Ok(view.clone());
        }
        self.fresh(s).await
    }

    /// Enter sends the form: guarded when the field's own form holds such a button, enabled or not yet (a Pay
    /// button that the form turns on once the field is filled). The session's last screen is used when it is sure.
    pub(super) async fn guard_submit(
        &mut self,
        s: &mut Session,
        c: &Consent,
        field: Option<&Element>,
    ) -> Result<Option<&'static str>, Error> {
        if c.approval == Some(Approval::Autonomous) {
            return Ok(None);
        }
        let now = match s.last.clone().filter(|_| !s.unsure) {
            Some(last) => last,
            None => self.fresh(s).await?,
        };
        let button = guard::submit_button(&now, field, &c.ask).cloned();
        self.guard_button(s, c, button).await
    }

    /// `press enter` sends what has focus: a focused guarded button, or the focused field's form. A button that was
    /// disabled on the session's last screen may be enabled by now, so that screen is read again.
    pub(super) async fn guard_enter(
        &mut self,
        s: &mut Session,
        c: &Consent,
    ) -> Result<Option<&'static str>, Error> {
        if c.approval == Some(Approval::Autonomous) {
            return Ok(None);
        }
        let sure = |last: &Rendered| !s.unsure && !guard::waiting(last, &c.ask);
        let now = match s.last.clone().filter(sure) {
            Some(last) => last,
            None => self.fresh(s).await?,
        };
        let button = guard::entered(&now, &c.ask).cloned();
        self.guard_button(s, c, button).await
    }

    pub(super) async fn guard_button(
        &mut self,
        s: &mut Session,
        c: &Consent,
        button: Option<Element>,
    ) -> Result<Option<&'static str>, Error> {
        let Some((button, category)) =
            button.and_then(|b| guard::category(&b, &c.ask).map(|k| (b, k)))
        else {
            return Ok(None);
        };
        let label = button
            .label
            .clone()
            .or(button.value.clone())
            .unwrap_or_default();
        let ask = |now: &Rendered, details: Vec<String>| Error::NeedsApproval {
            label: label.clone(),
            category,
            app: guard::app_name(now),
            details,
        };
        let approval = c
            .approval
            .filter(|a| !(self.once_spent && *a == Approval::Once));
        if let Some(shown) = c
            .approved
            .as_ref()
            .filter(|_| matches!(approval, Some(Approval::Once | Approval::Session)))
        {
            let now = self.fresh(s).await?;
            let details = guard::context(&now, &button);
            if shown.label != label || shown.details != details {
                return Err(ask(&now, details));
            }
        }
        match guard::stance(s, approval, category) {
            guard::Stance::Run(note) => {
                self.once_spent |= approval == Some(Approval::Once);
                self.guarded_out = true;
                Ok(note)
            }
            guard::Stance::Ask => {
                let now = self.fresh(s).await?;
                let details = guard::context(&now, &button);
                Err(ask(&now, details))
            }
        }
    }
}
