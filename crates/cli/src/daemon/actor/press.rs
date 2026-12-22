//! A tap on a control with a state of its own, and what the screen after it must show for the tap to be confirmed.

use super::*;

/// What a tap should have given its target, read from the screen the tap was aimed on.
pub(super) struct Press {
    r#ref: Ref,
    name: String,
    role: Role,
    /// Where the control stood, what it was called and what the app calls it, so a screen read after the tap can tell
    /// the control from whatever an app put in its place or under its ref (a recycled row, a list that re-laid out).
    label: Option<String>,
    id: Option<String>,
    bounds: Rect,
    flag: ElementState,
    want: bool,
    dialog_before: bool,
}

impl Press {
    /// A tap on an unselected tab or segment of a group that shows one selected, on a switch or a checkbox
    /// (when it reports its state), or on an unchecked radio. A web view's controls are read from pixels elsewhere.
    pub(super) fn of(
        before: Option<&Rendered>,
        target: Option<&Element>,
        count: u32,
        long: bool,
        settle: bool,
    ) -> Option<Press> {
        let (before, e) = (before?, target?);
        if !settle || count != 1 || long || !e.state.contains(ElementState::ENABLED) {
            return None;
        }
        let (flag, want) = match e.role {
            Role::Tab | Role::Button
                if !e.state.contains(ElementState::SELECTED)
                    && one_of_a_chosen_group(before, e) =>
            {
                (ElementState::SELECTED, true)
            }
            Role::Switch | Role::Checkbox if e.state.contains(ElementState::CHECKABLE) => (
                ElementState::CHECKED,
                !e.state.contains(ElementState::CHECKED),
            ),
            Role::Radio
                if e.state.contains(ElementState::CHECKABLE)
                    && !e.state.contains(ElementState::CHECKED) =>
            {
                (ElementState::CHECKED, true)
            }
            _ => return None,
        };
        if before.in_web_view(e.r#ref) {
            return None;
        }
        let name = e.label.clone().or_else(|| e.id.clone())?;
        Some(Press {
            r#ref: e.r#ref,
            name,
            role: e.role,
            label: e.label.clone(),
            id: e.id.clone(),
            bounds: e.bounds,
            flag,
            want,
            dialog_before: has_dialog(before),
        })
    }

    /// Whether the screen shows the state: `None` when it cannot say (the control is gone, or a dialog came up that
    /// may hold the change back).
    pub(super) fn verdict(&self, after: Option<&Rendered>) -> Option<bool> {
        let after = after?;
        if !self.dialog_before && has_dialog(after) {
            return None;
        }
        let e = &after.elements[after.index_of(self.r#ref)?];
        Some(e.state.contains(self.flag) == self.want)
    }

    /// The state a screen read after the tap shows on the control it was aimed at: `Some(state)` only while that
    /// screen still holds the same control — same role, same name, same place — and `None` when it cannot say: the
    /// control left the screen, moved, was replaced, or a dialog came up that was not there before and may hold the
    /// change back. `verdict` asks what the ref holds; this asks whether the ref is still the control, which is what a
    /// reply needs before it says a state came from this tap.
    pub(super) fn witnessed(&self, after: &Rendered) -> Option<bool> {
        if !self.dialog_before && has_dialog(after) {
            return None;
        }
        let e = &after.elements[after.index_of(self.r#ref)?];
        let same = e.role == self.role
            && e.bounds == self.bounds
            && e.label == self.label
            && e.id == self.id;
        // A switch or check box that stopped reporting a state of its own has not become `off`: the state still has to
        // come from the control, or the loss of both traits would read as the state a tap was asked to give it.
        let reported =
            self.flag != ElementState::CHECKED || e.state.contains(ElementState::CHECKABLE);
        (same && reported).then(|| e.state.contains(self.flag) == self.want)
    }

    /// The state one tap on this control gives it.
    pub(super) fn wanted(&self) -> bool {
        self.want
    }

    /// The ref the tap was aimed at, which a read on the platform's own identity names back.
    pub(super) fn aimed_at(&self) -> Ref {
        self.r#ref
    }

    /// What a reply calls a state of this control: `on`, `checked`.
    pub(super) fn state(&self, on: bool) -> &'static str {
        match (self.role, on) {
            (Role::Switch, true) => "on",
            (Role::Switch, false) => "off",
            (_, true) => "checked",
            (_, false) => "unchecked",
        }
    }

    /// The state a screen was seen to show on the control: `"Wi-Fi" is on`, `"Accept terms" is checked`.
    pub(super) fn showed(&self) -> String {
        format!("\"{}\" is {}", self.name, self.state(self.want))
    }

    pub(super) fn words(&self) -> String {
        let is = match (self.role, self.want) {
            (Role::Tab | Role::Button, _) => "is not selected",
            (Role::Radio, _) => "is still unchecked",
            (Role::Switch, true) => "is still off",
            (Role::Switch, false) => "is still on",
            (_, true) => "is still unchecked",
            (_, false) => "is still checked",
        };
        format!("\"{}\" {is}", self.name)
    }
}

/// One of two or more controls of a kind in one row under one parent, another of which is selected: a tab bar, a
/// segmented control. A button beside the row, or under it, is not one of them.
/// The bar need not call its items tabs (the Testbed's are buttons that carry the selected trait).
fn one_of_a_chosen_group(before: &Rendered, e: &Element) -> bool {
    let group: Vec<&Element> = before
        .siblings_of(e.r#ref)
        .into_iter()
        .filter(|g| {
            g.role == e.role
                && (g.bounds.y - e.bounds.y).abs() <= 2.0
                && (g.bounds.h - e.bounds.h).abs() <= 2.0
        })
        .collect();
    group.len() >= 2
        && group
            .iter()
            .any(|g| g.state.contains(ElementState::SELECTED))
}

fn has_dialog(tree: &Rendered) -> bool {
    tree.elements
        .iter()
        .any(|e| matches!(e.role, Role::Dialog | Role::Alert))
}
