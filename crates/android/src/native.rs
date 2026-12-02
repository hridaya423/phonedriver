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
use crate::layouts::{self, LayoutView, Unit, Val};

/// A read of Compose that holds the app's main thread longer than this is said on the closing line.
const SLOW: std::time::Duration = std::time::Duration::from_millis(100);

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

/// What an APK says about the app's code: its layouts, and the hashes Compose gives the app's own packages.
struct Parsed {
    views: Vec<LayoutView>,
    hashes: String,
    compose: bool,
    infos: HashMap<i32, String>,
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
    let id = app.to_string();
    let read = tokio::task::spawn_blocking(move || parse(&bytes, &id))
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

fn parse(apk: &[u8], app: &str) -> std::result::Result<Parsed, String> {
    let views = layouts::read(apk)?;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(apk)).map_err(|e| e.to_string())?;
    let names: Vec<String> = zip
        .file_names()
        .filter_map(std::result::Result::ok)
        .filter(|n| n.starts_with("classes") && n.ends_with(".dex"))
        .map(|n| n.into_owned())
        .collect();
    let mut dexes = Vec::new();
    for name in names {
        let mut bytes = Vec::new();
        let mut entry = zip.by_name(&name).map_err(|e| e.to_string())?;
        std::io::Read::read_to_end(&mut entry, &mut bytes).map_err(|e| e.to_string())?;
        dexes.push(bytes);
    }
    let own = |prefix: &str| -> std::collections::BTreeSet<String> {
        dexes
            .iter()
            .flat_map(|d| crate::dex::packages(d, prefix))
            .collect()
    };
    let mut packages = own(app);
    if packages.is_empty()
        && let Some((parent, _)) = app.rsplit_once('.')
    {
        packages = own(parent);
    }
    let hashes = packages
        .iter()
        .map(|p| crate::dex::hash(p))
        .collect::<Vec<_>>()
        .join(",");
    let compose = dexes
        .iter()
        .any(|d| crate::dex::has(d, "Landroidx/compose/ui/platform/AndroidComposeView;"));
    let infos = if compose {
        let all: Vec<&[u8]> = dexes.iter().map(Vec::as_slice).collect();
        crate::dex::compose_infos(&all)
    } else {
        HashMap::new()
    };
    Ok(Parsed {
        views,
        hashes,
        compose,
        infos,
    })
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

pub async fn sight(adb: &Adb, serial: &str, app: &AppId, density: f32) -> Result<Sight> {
    package_name(app)?;
    let parsed = apk(adb, serial, &app.0).await?;
    let mut made = made(&parsed.views);
    let mut frameworks = Vec::new();
    if !made.is_empty() {
        frameworks.push("Android layouts");
    }
    let mut note = None;
    if parsed.compose {
        match crate::compose::read(adb, serial, &app.0, density, &parsed.hashes, &parsed.infos)
            .await
        {
            Ok(Some(read)) => {
                if !read.made.is_empty() {
                    frameworks.push("Compose");
                }
                made.extend(read.made);
                if read.held > SLOW {
                    note = Some(format!(
                        "Compose's read {} {} ms",
                        phonedriver_core::sight::HELD_NOTE,
                        read.held.as_millis()
                    ));
                }
            }
            Ok(None) => {}
            Err(e) => {
                made.retain(|m| m.identifier.is_some());
                note = Some(format!(
                    "Compose not read: {}; layout views with no id are left out, since one may be a Compose node",
                    why(&e)
                ));
            }
        }
    }
    if made.is_empty() && note.is_none() {
        return Err(refused(format!(
            "{} gives no source lines: it is not a Flutter debug build (its log names no Dart VM service), its package has no layout files with ids or text, and it shows no Compose. A Flutter debug build gives lines (`flutter run --debug`)",
            app.0
        )));
    }
    if frameworks.is_empty() {
        frameworks.push("Android layouts");
    }
    Ok(Sight {
        framework: frameworks.join(" and "),
        root: String::new(),
        made,
        note,
    })
}

fn why(e: &Error) -> String {
    match e {
        Error::Refused { detail } => detail.clone(),
        other => other.to_string(),
    }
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
    #[ignore = "a spike: PD_APK_FILE and PD_JSON name the app's APK and one read of its Compose"]
    fn spike_keys() {
        let apk = std::fs::read(std::env::var("PD_APK_FILE").unwrap()).unwrap();
        let p = parse(&apk, "dev.phonedriver.testbed").unwrap();
        println!("infos {} hashes {}", p.infos.len(), p.hashes);
        let json = std::fs::read_to_string(std::env::var("PD_JSON").unwrap()).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        let groups = v["groups"].as_array().unwrap();
        let known = groups
            .iter()
            .filter(|g| {
                g[1].as_i64()
                    .is_some_and(|k| p.infos.contains_key(&(k as i32)))
            })
            .count();
        println!("groups {} known {}", groups.len(), known);
        let nodes: Vec<i64> = v["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|n| n["g"].as_i64())
            .collect();
        for (i, g) in groups.iter().enumerate() {
            if g[2] != 1 {
                continue;
            }
            let k = g[1].as_i64().map(|k| k as i32);
            let info = k.and_then(|k| p.infos.get(&k)).map(|s| &s[..s.len().min(70)]);
            println!(
                "{i} d{} {:?}{} {:?}",
                g[0],
                g[1],
                if nodes.contains(&(i as i64)) { " NODE" } else { "" },
                info
            );
        }
        for k in [51907373, -1446569784, 125, 439770924, -1073795767] {
            println!("KEY {k} => {:?}", p.infos.get(&k));
        }
        let made = crate::compose::made(&json, 2.625, &p.infos, &p.hashes).unwrap();
        println!(
            "made {} with a line {}",
            made.len(),
            made.iter().filter(|m| m.line > 0).count()
        );
        for m in made.iter().take(40) {
            println!("{} {} {} {:?}", m.widget, m.file, m.line, m.identifier);
        }
    }
}
