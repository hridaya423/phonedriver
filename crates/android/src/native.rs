//! Source Sight for an app's own Android views (decision D495): the layout file and line that declares a view,
//! read from the layouts compiled into the app's APK. Nothing runs on the device but `pm path` and `stat`; the
//! APK is read over adb's sync service and its parse is kept until the file changes. A Compose app gets its layout
//! lines only (decisions D908, D1175).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use phonedriver_core::device::{AppId, Result};
use phonedriver_core::error::Error;
use phonedriver_core::sight::{Made, Sight};

use crate::adb::Adb;
use crate::device::package_name;
use crate::layouts::{self, LayoutView, Unit, Val};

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

/// What an APK says about the app's views: its layouts, and whether it carries Compose.
struct Parsed {
    views: Vec<LayoutView>,
    compose: bool,
}

type Read = Arc<Parsed>;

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
        .ok_or_else(|| {
            if listed.contains("package:") {
                refused(format!(
                    "{app} is a system app, which phonedriver does not read the layouts of"
                ))
            } else {
                refused(format!("{app} is not installed on this device"))
            }
        })?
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
    let read = tokio::task::spawn_blocking(move || parse(&bytes))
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

const COMPOSE_VIEW: &[u8] = b"Landroidx/compose/ui/platform/AndroidComposeView;";

/// Whether `needle` is in what `from` reads, held a buffer at a time.
fn mentions(from: &mut impl std::io::Read, needle: &[u8]) -> std::io::Result<bool> {
    let mut buf = vec![0; 64 << 10];
    let mut kept = 0;
    loop {
        let read = from.read(&mut buf[kept..])?;
        if read == 0 {
            return Ok(false);
        }
        let held = kept + read;
        if buf[..held].windows(needle.len()).any(|w| w == needle) {
            return Ok(true);
        }
        kept = held.min(needle.len() - 1);
        buf.copy_within(held - kept..held, 0);
    }
}

fn parse(apk: &[u8]) -> std::result::Result<Parsed, String> {
    let views = layouts::read(apk)?;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(apk)).map_err(|e| e.to_string())?;
    let names: Vec<String> = zip
        .file_names()
        .filter_map(std::result::Result::ok)
        .filter(|n| n.starts_with("classes") && n.ends_with(".dex"))
        .map(|n| n.into_owned())
        .collect();
    let mut compose = false;
    for name in names {
        let mut entry = zip.by_name(&name).map_err(|e| e.to_string())?;
        compose = mentions(&mut entry, COMPOSE_VIEW).map_err(|e| e.to_string())?;
        if compose {
            break;
        }
    }
    Ok(Parsed { views, compose })
}

/// The attributes of a layout element that an accessibility fix reads, as the layout wrote them.
fn fixable(v: &LayoutView) -> Vec<(String, String)> {
    const NAMES: [&str; 7] = [
        "layout_width",
        "layout_height",
        "contentDescription",
        "hint",
        "text",
        "minWidth",
        "minHeight",
    ];
    v.attrs
        .iter()
        .filter(|(n, _)| NAMES.contains(&n.as_str()))
        .map(|(n, val)| {
            let shown = match val {
                Val::Str(s) => s.clone(),
                Val::Dim(x, Unit::Dp) => format!("{x}dp"),
                Val::Dim(x, _) => format!("{x}"),
                Val::Int(-1) => "match_parent".into(),
                Val::Int(-2) => "wrap_content".into(),
                Val::Int(i) => i.to_string(),
                Val::Ref(r) => v
                    .text
                    .clone()
                    .filter(|_| n == "text")
                    .unwrap_or_else(|| format!("@{r:x}")),
                Val::Other => String::new(),
            };
            (n.clone(), shown)
        })
        .collect()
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
            attrs: fixable(v),
            ..Made::default()
        })
        .collect()
}

pub async fn sight(adb: &Adb, serial: &str, app: &AppId) -> Result<Sight> {
    package_name(app)?;
    let parsed = apk(adb, serial, &app.0).await?;
    sight_of(&parsed, &app.0)
}

/// The app's layout views; in a Compose app, those with an id.
fn sight_of(parsed: &Parsed, app: &str) -> Result<Sight> {
    let mut made = made(&parsed.views);
    if parsed.compose {
        made.retain(|m| m.identifier.is_some());
    }
    let unread = parsed.compose.then_some(COMPOSE_NOTE);
    if made.is_empty() {
        let compose = unread.map_or_else(String::new, |note| format!("; {note}"));
        return Err(refused(format!(
            "{app} gives no source lines: it is not a Flutter debug build (its log names no Dart VM service) and its package has no layout file with a view to find{compose}. A Flutter debug build gives lines (`flutter run --debug`)"
        )));
    }
    Ok(Sight {
        framework: "Android layouts".into(),
        root: String::new(),
        made,
        note: unread.map(str::to_string),
        drawn: None,
    })
}

/// Why a Compose app's calls get no lines: on screens that move by themselves (a pager, a list that scrolls itself,
/// an offset that changes every frame) the accessibility tree can lag Compose's own layout by a whole row, so a line
/// could be wrong with nothing to tell (decision D908).
const COMPOSE_NOTE: &str = "Compose source lines are not in this release, so a layout view with no id is left out: it may be a Compose node";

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
        let tiny = made
            .iter()
            .find(|m| m.file.ends_with("shop.xml") && m.identifier.as_deref() == Some("pay"))
            .unwrap();
        assert!(
            tiny.attrs
                .contains(&("layout_width".to_string(), "24dp".to_string()))
                && tiny
                    .attrs
                    .contains(&("layout_height".to_string(), "wrap_content".to_string())),
            "{:?}",
            tiny.attrs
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

    #[test]
    fn in_an_app_with_compose_only_views_with_an_id_are_kept_and_the_reply_says_why() {
        let apk = include_bytes!("../tests/fixtures/views/views.apk");
        let parsed = |compose| {
            let mut views = layouts::read(apk).unwrap();
            views.push(LayoutView {
                file: "res/layout/shop.xml".into(),
                line: 40,
                tag: "Button".into(),
                id: None,
                text: Some("One".into()),
                attrs: Vec::new(),
            });
            Parsed { views, compose }
        };
        let plain = sight_of(&parsed(false), "dev.x").unwrap();
        assert!(plain.note.is_none() && plain.made.iter().any(|m| m.identifier.is_none()));
        let mixed = sight_of(&parsed(true), "dev.x").unwrap();
        assert!(mixed.made.iter().all(|m| m.identifier.is_some()));
        assert_eq!(mixed.framework, "Android layouts");
        assert_eq!(
            mixed.note.unwrap(),
            "Compose source lines are not in this release, so a layout view with no id is left out: it may be a Compose node"
        );
        let bare = Parsed {
            views: Vec::new(),
            compose: true,
        };
        let e = sight_of(&bare, "dev.x").unwrap_err().to_string();
        assert!(
            e.contains("Compose source lines are not in this release") && !e.contains("--source"),
            "{e}"
        );
    }

    /// A dex whose one type is `class`, with `tail` after its string.
    fn dex(class: &str, tail: &[u8]) -> Vec<u8> {
        let mut dex = vec![0u8; 0x78];
        for (at, word) in [(0x3C, 0x70u32), (0x40, 1), (0x44, 0x74), (0x70, 0x78)] {
            dex[at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
        dex.push(class.len() as u8);
        dex.extend_from_slice(class.as_bytes());
        dex.push(0);
        dex.extend_from_slice(tail);
        dex
    }

    fn with_dex(dex: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let apk = include_bytes!("../tests/fixtures/views/views.apk");
        let mut zip = zip::ZipWriter::new_append(std::io::Cursor::new(apk.to_vec())).unwrap();
        zip.start_file("classes9.dex", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(dex).unwrap();
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn compose_named_across_two_reads_of_a_dex_is_found() {
        for before in [0, (64 << 10) - 10, (128 << 10) + 3] {
            let mut tail = vec![0u8; before];
            tail.extend_from_slice(COMPOSE_VIEW);
            assert!(
                parse(&with_dex(&dex("La/B;", &tail))).unwrap().compose,
                "{before}"
            );
        }
        let cut = &COMPOSE_VIEW[..COMPOSE_VIEW.len() - 1];
        assert!(!parse(&with_dex(&dex("La/B;", cut))).unwrap().compose);
    }

    #[test]
    fn an_apk_whose_code_names_compose_says_so() {
        use std::io::Write;
        let apk = include_bytes!("../tests/fixtures/views/views.apk");
        assert!(!parse(apk).unwrap().compose);
        let mut zip = zip::ZipWriter::new_append(std::io::Cursor::new(apk.to_vec())).unwrap();
        zip.start_file("classes9.dex", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"dex Landroidx/compose/ui/platform/AndroidComposeView; end")
            .unwrap();
        let with = zip.finish().unwrap().into_inner();
        assert!(parse(&with).unwrap().compose);
    }
}
