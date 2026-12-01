//! Source Sight for an app's own Android views (decision D495): the layout file and line that declares a view,
//! read from the layouts compiled into the app's APK. Nothing runs on the device but `pm path` and `stat`; the
//! APK is read over adb's sync service and its parse is kept until the file changes.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use phonedriver_core::device::{AppId, Result};
use phonedriver_core::error::Error;
use phonedriver_core::sight::{Made, Sight};

use crate::adb::Adb;
use crate::device::package_name;
use crate::layouts::{self, LayoutView};

/// The largest APK that is read whole.
const APK_LIMIT: u64 = 400 << 20;

/// Names the support libraries give their own layouts. Their ids sit in the same table as the app's, so a view of
/// the app called `title` would otherwise be one of several.
const LIBRARY: [&str; 12] = [
    "abc_",
    "design_",
    "m3_",
    "mtrl_",
    "material_",
    "notification_",
    "select_dialog_",
    "support_",
    "browser_actions_",
    "ime_",
    "preference_",
    "androidx_",
];

type Read = Arc<Vec<LayoutView>>;

fn kept() -> &'static Mutex<HashMap<String, Read>> {
    static KEPT: OnceLock<Mutex<HashMap<String, Read>>> = OnceLock::new();
    KEPT.get_or_init(Default::default)
}

fn refused(detail: String) -> Error {
    Error::Refused { detail }
}

fn library(file: &str) -> bool {
    let name = file.rsplit('/').next().unwrap_or(file);
    LIBRARY.iter().any(|p| name.starts_with(p))
}

async fn apk(adb: &Adb, serial: &str, app: &str) -> Result<Read> {
    let listed = adb
        .shell(serial, &format!("pm path {app}"))
        .await?
        .stdout_text();
    let path = listed
        .lines()
        .filter_map(|l| l.trim().strip_prefix("package:"))
        .find(|p| p.ends_with("/base.apk"))
        .ok_or_else(|| refused(format!("{app} is not installed on this device")))?
        .to_string();
    let stamp = adb
        .shell(serial, &format!("stat -c '%s %Y' {path}"))
        .await?
        .stdout_text();
    let key = format!("{serial} {path} {}", stamp.trim());
    if let Some(read) = kept().lock().ok().and_then(|k| k.get(&key).cloned()) {
        return Ok(read);
    }
    let bytes = adb.pull(serial, &path, APK_LIMIT).await?;
    let read = tokio::task::spawn_blocking(move || layouts::read(&bytes))
        .await
        .map_err(|e| refused(e.to_string()))?
        .map_err(|e| refused(format!("{app}'s APK could not be read: {e}")))?;
    let read = Arc::new(read);
    if let Ok(mut k) = kept().lock() {
        k.retain(|old, _| !old.starts_with(&format!("{serial} {path} ")));
        k.insert(key, read.clone());
    }
    Ok(read)
}

/// The views the app's own layouts declare, as entries that name an element directly.
pub fn made(views: &[LayoutView]) -> Vec<Made> {
    views
        .iter()
        .filter(|v| !library(&v.file) && (v.id.is_some() || v.text.is_some()))
        .map(|v| Made {
            widget: v.tag.rsplit('.').next().unwrap_or(&v.tag).to_string(),
            file: v.file.clone(),
            line: v.line,
            text: v.text.clone(),
            identifier: v.id.clone(),
            exact: true,
            ..Made::default()
        })
        .collect()
}

pub async fn sight(adb: &Adb, serial: &str, app: &AppId) -> Result<Sight> {
    package_name(app)?;
    let views = apk(adb, serial, &app.0).await?;
    let made = made(&views);
    if made.is_empty() {
        return Err(refused(format!(
            "{} gives no source lines: it is not a Flutter debug build (its log names no Dart VM service) and its package has no layout files with ids or text. A Flutter debug build gives lines (`flutter run --debug`)",
            app.0
        )));
    }
    Ok(Sight {
        framework: "Android layouts".into(),
        root: String::new(),
        made,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_library_layout_and_a_view_with_nothing_to_find_it_by_are_left_out() {
        let apk = include_bytes!("../tests/fixtures/views/views.apk");
        let mut views = layouts::read(apk).unwrap();
        views.push(LayoutView {
            file: "res/layout/abc_alert_dialog_title_material.xml".into(),
            line: 20,
            tag: "TextView".into(),
            id: Some("title".into()),
            text: None,
            attrs: Vec::new(),
        });
        let made = made(&views);
        assert!(made.iter().all(|m| !m.file.contains("abc_")), "{made:#?}");
        assert!(made.iter().all(|m| m.exact));
        assert!(
            !made.iter().any(|m| m.widget == "LinearLayout"),
            "{made:#?}"
        );
        let pay: Vec<_> = made
            .iter()
            .filter(|m| m.identifier.as_deref() == Some("pay"))
            .map(|m| (m.file.as_str(), m.line, m.widget.as_str()))
            .collect();
        assert_eq!(
            pay,
            [
                ("res/layout/cart.xml", 6, "Button"),
                ("res/layout/shop.xml", 13, "Button")
            ]
        );
    }
}
