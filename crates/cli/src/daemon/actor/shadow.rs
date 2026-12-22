//! Experiment A of the event study (0.2.5 task 5): the read a reply's settle already made that first held the next
//! step's target, against the wait it ended with. It sends, waits and reads nothing, and only a trace with
//! `--trace-full` keeps it.

use super::*;

/// One action's parallel decision, from its clock to the end of the settle that answered it.
#[derive(Default)]
pub(super) struct Shadow {
    full: bool,
    /// The settle said what it is for: a next step's target, or why it was given none.
    described: bool,
    next: bool,
    /// Why it was given no target, when it was not.
    why: &'static str,
    /// A frame went by unseen, or the event channel dropped what it could not keep.
    lost: bool,
    /// A window changed while a read was in flight, so that read may be of the screen before the change.
    raced: bool,
    reads: u32,
    held: u32,
    /// When a read that began on a screen which had drawn since the input finished holding the target.
    hint: Option<Duration>,
}

impl Shadow {
    pub(super) fn new(full: bool) -> Shadow {
        Shadow {
            full,
            ..Shadow::default()
        }
    }

    /// Whether the trace keeps this. The clock and the frame scan a read needs are behind it, so a settle on a trace
    /// that keeps nothing runs neither.
    pub(super) fn full(&self) -> bool {
        self.full
    }

    pub(super) fn arm(&mut self) {
        *self = Shadow::new(self.full);
    }

    pub(super) fn lost(&mut self) {
        self.lost = true;
    }

    /// What the settle that is about to run is for.
    pub(super) fn offered(&mut self, next: bool, why_not: &'static str) {
        self.described = true;
        self.next = next;
        if !next {
            self.why = why_not;
        }
    }

    /// A read the settle made: when it began, when the tree came back, whether it held the target, whether a window
    /// changed while it was in flight, and the frames the settle has seen draw since the action began. The target is
    /// in hand when the tree came back, and only if a draw since the input was seen before the read began.
    pub(super) fn read(
        &mut self,
        began: Duration,
        done: Duration,
        held: bool,
        raced: bool,
        drawn: &[(Duration, Rect)],
    ) {
        if !self.described {
            return;
        }
        self.reads = self.reads.saturating_add(1);
        if raced {
            self.raced = true;
        }
        if self.hint.is_some() || !held {
            return;
        }
        self.held = self.held.saturating_add(1);
        if self.lost || raced {
            return;
        }
        if drawn.iter().any(|(at, _)| *at <= began) {
            self.hint = Some(done);
        }
    }

    /// The record, or `None` for a settle nobody keeps: one the settle was not told about, or one this trace holds
    /// nothing of.
    pub(super) fn end(&mut self, started: Duration, now: Duration) -> Option<Report> {
        if !self.full || !self.described {
            return None;
        }
        let hint = self.hint.map(|hint| hint.saturating_sub(started));
        let report = Report {
            next: self.next,
            lost: self.lost,
            raced: self.raced,
            reads: self.reads,
            hint,
            // A settle that lost evidence or read through a change cannot say an earlier stop would have ended it:
            // what the screen went on to do is not known.
            later: hint
                .filter(|_| !self.lost && !self.raced)
                .map(|hint| now.saturating_sub(started).saturating_sub(hint)),
            why: match (self.next, hint) {
                (false, _) => Some(self.why),
                (true, None) => Some(self.why_none()),
                (true, Some(_)) => None,
            },
        };
        *self = Shadow::new(self.full);
        Some(report)
    }

    /// Why no read counted: evidence went missing, no read ran, none held the target, a change went through the read
    /// that did, or the screen never drew the action.
    fn why_none(&self) -> &'static str {
        if self.lost {
            return "loss";
        }
        if self.reads == 0 {
            return "no_read";
        }
        if self.held == 0 {
            return "not_qualified";
        }
        if self.raced {
            return "raced";
        }
        "no_draw"
    }
}

/// The shadow's numbers for one settle, as plain values: it is not a JSON tree of its own.
#[derive(Clone, Copy)]
pub(super) struct Report {
    next: bool,
    lost: bool,
    raced: bool,
    reads: u32,
    hint: Option<Duration>,
    /// Time the settle ran on after the hint. Not "saved": one read is a hint, not the evidence a guarded step needs.
    later: Option<Duration>,
    why: Option<&'static str>,
}

impl Report {
    /// Into the record the reply's settle already builds, beside the rest of its trace.
    pub(super) fn write_into(self, record: &mut Value, ms: impl Fn(Duration) -> f64) {
        record["shadow_next"] = json!(self.next);
        record["shadow_lost"] = json!(self.lost);
        record["shadow_raced"] = json!(self.raced);
        if self.next {
            record["shadow_reads"] = json!(self.reads);
        }
        match (self.hint, self.later) {
            (Some(hint), Some(later)) => {
                record["shadow_hint_ms"] = json!(ms(hint));
                record["shadow_later_ms"] = json!(ms(later));
            }
            (Some(hint), None) => record["shadow_hint_ms"] = json!(ms(hint)),
            (None, _) => record["shadow_why"] = json!(self.why),
        }
    }
}
