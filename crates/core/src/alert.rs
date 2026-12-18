//! System alerts: windows the system, not the foreground app, put over the screen (decision D23).

use serde::{Deserialize, Serialize};

use crate::element::Role;
use crate::geometry::Size;
use crate::raw::{RawNode, RawTree, RawWindow};

/// Packages whose small windows are dialogs: runtime permissions, the installer, and the system server (ANR and crash
/// dialogs, the "open with" chooser).
const DIALOG_PACKAGES: &[&str] = &[
    "com.android.permissioncontroller",
    "com.google.android.permissioncontroller",
    "com.android.packageinstaller",
    "com.google.android.packageinstaller",
    "com.android.vpndialogs",
    "android",
];

/// Ids of the framework's `AlertDialog` layout and of the "isn't responding" dialog. System UI dialogs (USB debugging,
/// screen capture) are alert windows when they carry one of these; its volume panel and shade do not.
const DIALOG_IDS: &[&str] = &[
    "android:id/alertTitle",
    "android:id/parentPanel",
    "android:id/aerr_close",
    "android:id/aerr_wait",
];

const TITLE_IDS: &[&str] = &[
    "permission_message",
    "alertTitle",
    "aerr_title",
    "message",
    "title",
];

/// A window larger than this share of the screen is a page, not a dialog.
const DIALOG_AREA: f32 = 0.9;

/// A system alert on screen: the package that owns it and the question it asks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertLine {
    pub package: String,
    pub title: Option<String>,
    /// Android's own dialog for an app that crashed (`app_error_dialog`). Its buttons carry the same ids in every
    /// language: `aerr_close` without the not-responding dialog's `aerr_wait`.
    #[serde(skip)]
    pub crash: bool,
}

/// The alerts of `tree`, topmost first. `screen` is the display size in points. A window of kind `alert` is one
/// already (the iOS runner marks SpringBoard's alerts so).
pub fn find(tree: &RawTree, screen: Size) -> Vec<(i32, AlertLine)> {
    tree.windows
        .iter()
        .filter(|w| is_alert(tree, w, screen))
        .map(|w| {
            let package = w.package.clone().unwrap_or_default();
            (
                w.id,
                AlertLine {
                    crash: package == "android" && is_crash_dialog(tree, w.id),
                    package,
                    title: title(tree, w.id),
                },
            )
        })
        .collect()
}

fn is_crash_dialog(tree: &RawTree, window: i32) -> bool {
    let has = |want: &str| nodes_of(tree, window).any(|n| n.resource_id.as_deref() == Some(want));
    has("android:id/aerr_close") && !has("android:id/aerr_wait")
}

fn nodes_of(tree: &RawTree, window: i32) -> impl Iterator<Item = &RawNode> {
    tree.nodes.iter().filter(move |n| n.window == window)
}

fn is_alert(tree: &RawTree, w: &RawWindow, screen: Size) -> bool {
    if w.kind == "alert" {
        return true;
    }
    if w.kind == "input_method" {
        return false;
    }
    let Some(package) = w.package.as_deref() else {
        return false;
    };
    let framework_dialog = nodes_of(tree, w.id).any(|n| {
        n.resource_id
            .as_deref()
            .is_some_and(|id| DIALOG_IDS.contains(&id))
    });
    let small = w.bounds.area() < DIALOG_AREA * screen.w * screen.h;
    let system = DIALOG_PACKAGES.contains(&package);
    let reads = nodes_of(tree, w.id).any(|n| n.label.is_some());
    reads
        && ((system && small)
            || (framework_dialog && (system || package == "com.android.systemui")))
}

fn title(tree: &RawTree, window: i32) -> Option<String> {
    let by_id = |want: &str| {
        nodes_of(tree, window).find_map(|n| {
            let id = n.resource_id.as_deref()?;
            let tail = id.rsplit('/').next()?;
            (tail == want).then(|| n.label.clone()).flatten()
        })
    };
    TITLE_IDS
        .iter()
        .find_map(|id| by_id(id))
        .or_else(|| {
            nodes_of(tree, window)
                .find(|n| n.role == Role::Heading && n.label.is_some())
                .and_then(|n| n.label.clone())
        })
        .or_else(|| {
            nodes_of(tree, window)
                .find(|n| n.actions.is_empty() && matches!(n.role, Role::Text) && n.label.is_some())
                .and_then(|n| n.label.clone())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Scale;

    const PHONE: Size = Size { w: 411.4, h: 923.4 };

    fn android(json: &str) -> RawTree {
        RawTree::from_android_json(json, Scale { density: 2.625 }).unwrap()
    }

    #[test]
    fn a_real_runtime_permission_dialog_is_an_alert_with_its_question() {
        let tree = android(include_str!(
            "../tests/fixtures/android/real_permission_dialog.json"
        ));
        let alerts = find(&tree, PHONE);
        assert_eq!(alerts.len(), 1);
        assert_eq!(
            alerts[0].1.package,
            "com.google.android.permissioncontroller"
        );
        assert_eq!(
            alerts[0].1.title.as_deref(),
            Some("Allow Camera to take pictures and record video?")
        );
    }
}
