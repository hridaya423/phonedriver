//! A tap on a control with a state of its own, and what the screen after it must show for the tap to be confirmed.

use super::*;

/// What a tap should have given its target, read from the screen the tap was aimed on.
pub(super) struct Press {
    r#ref: Ref,
    name: String,
    role: Role,
    flag: ElementState,
    want: bool,
    dialog_before: bool,
}

impl Press {
    /// A tap on an unselected tab or segment (when the bar reports selection at all), on a switch or a checkbox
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
            Role::Tab
                if !e.state.contains(ElementState::SELECTED)
                    && before.elements.iter().any(|t| {
                        t.role == Role::Tab && t.state.contains(ElementState::SELECTED)
                    }) =>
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

    pub(super) fn words(&self) -> String {
        let is = match (self.role, self.want) {
            (Role::Tab, _) => "is not selected",
            (Role::Radio, _) => "is still unchecked",
            (Role::Switch, true) => "is still off",
            (Role::Switch, false) => "is still on",
            (_, true) => "is still unchecked",
            (_, false) => "is still checked",
        };
        format!("\"{}\" {is}", self.name)
    }
}

fn has_dialog(tree: &Rendered) -> bool {
    tree.elements
        .iter()
        .any(|e| matches!(e.role, Role::Dialog | Role::Alert))
}
