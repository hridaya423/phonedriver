//! What a screen reader or a thumb would trip on, read from a screen's elements alone (decision D90): a control
//! with nothing to say, and a tap target smaller than the platform's guidelines ask for.

use crate::element::{Actions, Element, Role};
use crate::geometry::Rect;
use crate::render::Rendered;

/// Apple's Human Interface Guidelines ask for 44 by 44 points.
const IOS_TARGET: f32 = 44.0;
/// Android's accessibility guidelines ask for 48 by 48 dp.
pub const ANDROID_TARGET: f32 = 48.0;

/// Says what the size of a small target is measured from, for the reader to judge the finding.
pub const MEASURED_FROM: &str = "sizes are the bounds accessibility reports; a touch area the app enlarges (React Native `hitSlop`) is not seen";

/// One problem on the screen, as its line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Finding {
    Unnamed(String, usize),
    SmallTarget(String, usize),
}

impl Finding {
    pub fn line(&self) -> &str {
        match self {
            Finding::Unnamed(l, _) | Finding::SmallTarget(l, _) => l,
        }
    }

    /// The index of the element it is about, in the screen's element list.
    pub fn element(&self) -> usize {
        match self {
            Finding::Unnamed(_, i) | Finding::SmallTarget(_, i) => *i,
        }
    }
}

/// One finding for each problem on the screen, in screen order.
pub fn audit(r: &Rendered) -> Vec<Finding> {
    let device = r.header.device.as_ref();
    let target = match device {
        Some(d) if d.id.starts_with("android:") => ANDROID_TARGET,
        _ => IOS_TARGET,
    };
    let screen = device.map(|d| Rect {
        x: 0.0,
        y: 0.0,
        w: d.screen.w,
        h: d.screen.h,
    });
    let mut out = Vec::new();
    for (i, e) in r.elements.iter().enumerate() {
        if !acts(e) || e.bounds.w <= 0.0 || e.bounds.h <= 0.0 {
            continue;
        }
        if !named(r, i) {
            out.push(Finding::Unnamed(
                format!("{}: no name a screen reader can say", r.line(e)),
                i,
            ));
        } else if (e.bounds.w < target || e.bounds.h < target)
            && e.role != Role::Link
            && !cut_off(r, i, screen)
        {
            out.push(Finding::SmallTarget(
                format!(
                    "{}: {:.0}x{:.0}pt, under {target:.0}x{target:.0}pt",
                    r.line(e),
                    e.bounds.w,
                    e.bounds.h
                ),
                i,
            ));
        }
    }
    out
}

fn acts(e: &Element) -> bool {
    e.actions.intersects(Actions::TAP | Actions::EDIT)
        || matches!(
            e.role,
            Role::Button
                | Role::Switch
                | Role::Checkbox
                | Role::Radio
                | Role::Slider
                | Role::TextField
                | Role::SearchField
                | Role::SecureField
                | Role::Tab
                | Role::MenuItem
        )
}

/// A screen reader says an element's label, its hint, or the text inside it.
fn named(r: &Rendered, i: usize) -> bool {
    let says = |e: &Element| {
        [&e.label, &e.hint]
            .iter()
            .any(|t| t.as_deref().is_some_and(|t| !t.trim().is_empty()))
    };
    says(&r.elements[i])
        || (i + 1..r.elements.len()).any(|j| inside(r, j, i) && says(&r.elements[j]))
}

fn inside(r: &Rendered, mut j: usize, i: usize) -> bool {
    while let Some(p) = r.parents[j] {
        if p == i {
            return true;
        }
        j = p;
    }
    false
}

/// An element at the edge of the screen or of a list around it may be larger than the part on screen.
fn cut_off(r: &Rendered, i: usize, screen: Option<Rect>) -> bool {
    let b = r.elements[i].bounds;
    let at_edge = |c: Rect| {
        b.x <= c.x + 0.5
            || b.y <= c.y + 0.5
            || b.x + b.w >= c.x + c.w - 0.5
            || b.y + b.h >= c.y + c.h - 0.5
    };
    screen.is_some_and(at_edge)
        || (0..r.elements.len()).any(|a| {
            r.elements[a].actions.intersects(Actions::SCROLL)
                && inside(r, i, a)
                && at_edge(r.elements[a].bounds)
        })
}
