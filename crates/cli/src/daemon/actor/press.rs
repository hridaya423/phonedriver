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
    spinner: Option<(String, Element)>,
}

pub(super) fn spinner_row<'a>(screen: &'a Rendered, owner: &Element) -> Option<&'a Element> {
    let field = &screen.elements[screen.index_of(owner.r#ref)?];
    let [child] = field.children.as_slice() else {
        return None;
    };
    let row = &screen.elements[*child];
    (field.role == Role::Menu
        && field.label == owner.label
        && field.id == owner.id
        && field.bounds == owner.bounds
        && field.value.is_none()
        && row.state.contains(ElementState::SPINNER_SELECTION)
        && !row
            .state
            .intersects(ElementState::CUT | ElementState::PASSWORD)
        && row.label.is_some()
        && !screen.dialog_in_front())
    .then_some(row)
}

fn spinner_owner(
    session: &Session,
    popup: &Rendered,
    target: &Element,
) -> Option<(String, Element)> {
    let form = session.covered_by(popup)?;
    if form.header.app != popup.header.app || target.state.contains(ElementState::SPINNER_SELECTION)
    {
        return None;
    }
    let siblings = popup.siblings_of(target.r#ref);
    let mut checked = siblings
        .iter()
        .filter(|e| e.role == Role::Checkbox && e.state.contains(ElementState::CHECKED));
    let old = checked.next()?;
    if checked.next().is_some() {
        return None;
    }
    let app = &form.header.app.as_ref()?.id;
    let mut menus = form.elements.iter().filter(|e| e.role == Role::Menu);
    let owner = menus.next()?;
    if menus.next().is_some() {
        return None;
    }
    let row = spinner_row(form, owner)?;
    (row.r#ref == old.r#ref && row.label == old.label && popup.index_of(owner.r#ref).is_none())
        .then(|| (app.clone(), owner.clone()))
}

impl Press {
    /// A tap on an unselected tab or segment of a group that shows one selected, on a switch or a checkbox
    /// (when it reports its state), or on an unchecked radio. A web view's controls are read from pixels elsewhere.
    pub(super) fn of(
        session: &Session,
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
            flag,
            want,
            dialog_before: has_dialog(before),
            spinner: if e.role == Role::Checkbox && want {
                spinner_owner(session, before, e)
            } else {
                None
            },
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
        if let Some((app, owner)) = &self.spinner
            && after.header.app.as_ref().is_some_and(|a| &a.id == app)
            && after
                .elements
                .iter()
                .filter(|e| e.role == Role::Menu)
                .count()
                == 1
            && e.label.as_deref() == Some(self.name.as_str())
            && spinner_row(after, owner).is_some_and(|row| row.r#ref == self.r#ref)
        {
            return Some(true);
        }
        Some(e.state.contains(self.flag) == self.want)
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
