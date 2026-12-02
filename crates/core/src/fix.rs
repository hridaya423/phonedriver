//! Accessibility fixes in the code's own words (decision D500): for a finding of `snapshot --audit` on an element
//! whose source line is known, the one change that makes the finding go away. It is printed and never applied, and
//! only when the change is certain: a layout attribute the layout does not have, a size the layout writes as a
//! number, a size a Kotlin line writes as `.size(24.dp)`. Anything else leaves the finding as it is.

use std::path::Path;

use crate::audit::{ANDROID_TARGET, Finding};
use crate::element::{Element, Role};
use crate::sight::{Made, Sight};

/// How many lines after a composable's call line are searched for its size.
const CALL_LINES: usize = 8;

/// The fix for `finding`, as `fix <file>:<line>: <what to change>`.
pub fn fix(sight: &Sight, finding: &Finding, e: &Element, folder: Option<&Path>) -> Option<String> {
    let (i, _) = sight.locate(e).ok()?;
    let m = &sight.made[i];
    if !m.exact || m.file.is_empty() {
        return None;
    }
    let file = sight.shown(&m.file, folder);
    let (line, change) = match (finding, m.file.ends_with(".xml")) {
        (Finding::Unnamed(..), true) => (m.line, layout_unnamed(m, e)?),
        (Finding::SmallTarget(..), true) => (m.line, layout_size(m, e)?),
        (Finding::Unnamed(..), false) => (m.line, compose_name(m, e)),
        (Finding::SmallTarget(..), false) => compose_size(&file, m, folder)?,
    };
    Some(format!("fix {file}:{line}: {change}"))
}

fn suggestion(e: &Element, m: &Made) -> String {
    let id = e.id.as_deref().or(m.identifier.as_deref());
    let name = id
        .map(|i| i.split_once(":id/").map_or(i, |(_, n)| n))
        .unwrap_or_default();
    let words: Vec<&str> = name.split(['_', '-']).filter(|w| !w.is_empty()).collect();
    let words = match words.as_slice() {
        [first, rest @ ..] if first.len() <= 3 && !rest.is_empty() => rest,
        all => all,
    };
    let mut text = words.join(" ");
    if let Some(c) = text.get_mut(0..1) {
        c.make_ascii_uppercase();
    }
    if text.is_empty() { "…".into() } else { text }
}

fn attr<'a>(m: &'a Made, name: &str) -> Option<&'a str> {
    m.attrs
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.as_str())
}

fn layout_unnamed(m: &Made, e: &Element) -> Option<String> {
    let name = layout_name(m, e)?;
    let Some(size) = layout_changes(m, e) else {
        return Some(name);
    };
    let (add, _) = name.split_once(" to the <")?;
    Some(format!(
        "{add} and {} to the <{}>",
        size.join(" and "),
        m.widget
    ))
}

fn layout_name(m: &Made, e: &Element) -> Option<String> {
    if ["contentDescription", "hint", "text"]
        .iter()
        .any(|a| attr(m, a).is_some_and(|v| !v.trim().is_empty()))
    {
        return None;
    }
    let field = matches!(
        e.role,
        Role::TextField | Role::SearchField | Role::SecureField
    );
    let a = if field { "hint" } else { "contentDescription" };
    Some(format!(
        "add android:{a}=\"{}\" to the <{}>",
        suggestion(e, m),
        m.widget
    ))
}

fn layout_size(m: &Made, e: &Element) -> Option<String> {
    let changes = layout_changes(m, e)?;
    Some(format!("{} on the <{}>", changes.join(" and "), m.widget))
}

fn layout_changes(m: &Made, e: &Element) -> Option<Vec<String>> {
    let mut changes = Vec::new();
    for (side, now, min) in [
        (e.bounds.w, "layout_width", "minWidth"),
        (e.bounds.h, "layout_height", "minHeight"),
    ] {
        if side >= ANDROID_TARGET {
            continue;
        }
        match attr(m, now)? {
            "wrap_content" => changes.push(format!("add android:{min}=\"48dp\"")),
            v => {
                let dp: f32 = v.strip_suffix("dp")?.parse().ok()?;
                if dp >= ANDROID_TARGET {
                    return None;
                }
                changes.push(format!("set android:{now} to \"48dp\" (it is {v})"));
            }
        }
    }
    (!changes.is_empty()).then_some(changes)
}

fn compose_name(m: &Made, e: &Element) -> String {
    format!(
        "add .semantics {{ contentDescription = \"{}\" }} to the modifier of this {}",
        suggestion(e, m),
        m.widget
    )
}

/// A size the Kotlin call writes as `.size(24.dp)`, read from the project's own file: the call's line and the
/// lines after it, when exactly one such size is under the target.
fn compose_size(file: &str, m: &Made, folder: Option<&Path>) -> Option<(u32, String)> {
    let text = std::fs::read_to_string(folder?.join(file)).ok()?;
    let first = (m.line as usize).checked_sub(1)?;
    let mut found = Vec::new();
    for (n, line) in text.lines().enumerate().skip(first).take(CALL_LINES + 1) {
        for part in line.split(".size(").skip(1) {
            if let Some((num, _)) = part.split_once(".dp)")
                && let Ok(dp) = num.trim().parse::<f32>()
                && dp < ANDROID_TARGET
            {
                found.push((n as u32 + 1, num.trim().to_string()));
            }
        }
    }
    match found.as_slice() {
        [(n, dp)] => Some((*n, format!("change .size({dp}.dp) to .size(48.dp)"))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn made(widget: &str, file: &str, line: u32, id: &str, attrs: &[(&str, &str)]) -> Made {
        Made {
            widget: widget.into(),
            file: file.into(),
            line,
            identifier: Some(id.into()),
            exact: true,
            attrs: attrs
                .iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
            ..Made::default()
        }
    }

    fn screen(nodes: &str) -> crate::render::Rendered {
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","bounds":[0,0,400,800]}}],"nodes":[{nodes}]}}"#
        );
        let tree =
            crate::raw::RawTree::from_android_json(&json, crate::geometry::Scale { density: 1.0 })
                .unwrap();
        let nodes = crate::prune::prune(&tree);
        let refs = crate::refs::RefTable::default().assign(&tree, &nodes);
        let header = crate::render::Header {
            device: Some(crate::render::DeviceLine {
                id: "android:emulator-5554".into(),
                model: "Fake".into(),
                os: "Fake 1".into(),
                screen: crate::geometry::Size { w: 400.0, h: 800.0 },
                orientation: crate::render::Orientation::Portrait,
                notice: None,
            }),
            ..crate::render::Header::default()
        };
        crate::render::Rendered::build(nodes, &refs, header)
    }

    const NODES: &str = r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,400,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.ImageButton","id":"dev.x:id/sv_share","b":[20,100,68,148],"f":"vVe","a":["tap"]},
        {"p":0,"w":1,"cls":"android.widget.EditText","id":"dev.x:id/sv_note","b":[20,200,380,260],"f":"vVeE","a":["tap","set_text"]},
        {"p":0,"w":1,"cls":"android.widget.Button","id":"dev.x:id/sv_tiny","text":"T","b":[100,300,124,324],"f":"vVe","a":["tap"]},
        {"p":0,"w":1,"cls":"android.widget.Button","id":"dev.x:id/sv_wrap","text":"W","b":[100,400,130,424],"f":"vVe","a":["tap"]},
        {"p":0,"w":1,"cls":"android.view.View","b":[200,500,224,524],"f":"vVe","a":["tap"],"desc":"Tiny box"},
        {"p":0,"w":1,"cls":"android.view.View","b":[200,600,248,648],"f":"vVe","a":["tap"]}"#;

    fn sight() -> Sight {
        let px = |m: Made, b: [f32; 4]| Made {
            bounds: Some(crate::geometry::Rect {
                x: b[0],
                y: b[1],
                w: b[2] - b[0],
                h: b[3] - b[1],
            }),
            ..m
        };
        Sight {
            framework: "Android layouts and Compose".into(),
            root: String::new(),
            made: vec![
                made(
                    "ImageButton",
                    "res/layout/s.xml",
                    12,
                    "sv_share",
                    &[("layout_width", "48dp")],
                ),
                made(
                    "EditText",
                    "res/layout/s.xml",
                    20,
                    "sv_note",
                    &[("layout_width", "match_parent")],
                ),
                made(
                    "Button",
                    "res/layout/s.xml",
                    30,
                    "sv_tiny",
                    &[
                        ("layout_width", "24dp"),
                        ("layout_height", "24dp"),
                        ("text", "T"),
                    ],
                ),
                made(
                    "Button",
                    "res/layout/s.xml",
                    40,
                    "sv_wrap",
                    &[
                        ("layout_width", "wrap_content"),
                        ("layout_height", "wrap_content"),
                        ("text", "W"),
                    ],
                ),
                px(
                    made("Box", "Screen.kt", 3, "", &[]),
                    [200.0, 500.0, 224.0, 524.0],
                ),
                px(
                    made("Box", "Screen.kt", 9, "", &[]),
                    [200.0, 600.0, 248.0, 648.0],
                ),
            ],
            note: None,
        }
    }

    fn fixes(folder: Option<&Path>) -> Vec<String> {
        let r = screen(NODES);
        let s = sight();
        crate::audit::audit(&r)
            .iter()
            .map(|f| {
                fix(&s, f, &r.elements[f.element()], folder)
                    .unwrap_or_else(|| format!("none for {}", f.line()))
            })
            .collect()
    }

    #[test]
    fn a_layout_finding_gets_the_attribute_that_ends_it_and_a_sure_size_and_nothing_else() {
        let got = fixes(None);
        assert_eq!(
            got[0],
            "fix res/layout/s.xml:12: add android:contentDescription=\"Share\" to the <ImageButton>"
        );
        assert_eq!(
            got[1],
            "fix res/layout/s.xml:20: add android:hint=\"Note\" to the <EditText>"
        );
        assert_eq!(
            got[2],
            "fix res/layout/s.xml:30: set android:layout_width to \"48dp\" (it is 24dp) and set android:layout_height to \"48dp\" (it is 24dp) on the <Button>"
        );
        assert_eq!(
            got[3],
            "fix res/layout/s.xml:40: add android:minWidth=\"48dp\" and add android:minHeight=\"48dp\" on the <Button>"
        );
    }

    #[test]
    fn a_compose_name_is_a_modifier_and_a_compose_size_is_read_from_the_line_and_never_guessed() {
        assert_eq!(fixes(None).len(), 6);
        let got = fixes(None);
        assert!(
            got[4].starts_with("none for"),
            "no file to read: {}",
            got[4]
        );
        assert_eq!(
            got[5],
            "fix Screen.kt:9: add .semantics { contentDescription = \"…\" } to the modifier of this Box"
        );
        let dir = std::env::temp_dir().join(format!("pd-fix-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("Screen.kt"),
            "a\nb\nBox(\n    Modifier.size(24.dp)\n        .clickable {},\n)\n",
        )
        .unwrap();
        let got = fixes(Some(&dir));
        assert_eq!(
            got[4],
            "fix Screen.kt:4: change .size(24.dp) to .size(48.dp)"
        );
        std::fs::write(
            dir.join("Screen.kt"),
            "a\nb\nBox(\n    Modifier.size(24.dp).size(30.dp)\n)\n",
        )
        .unwrap();
        assert!(fixes(Some(&dir))[4].starts_with("none for"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_unnamed_control_that_is_also_small_gets_both_changes_in_one_line() {
        let r = screen(
            r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,400,800],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.EditText","id":"dev.x:id/sv_note","b":[20,200,380,240],"f":"vVeE","a":["tap","set_text"]}"#,
        );
        let s = Sight {
            framework: "Android layouts".into(),
            root: String::new(),
            made: vec![made(
                "EditText",
                "res/layout/s.xml",
                20,
                "sv_note",
                &[
                    ("layout_width", "match_parent"),
                    ("layout_height", "wrap_content"),
                ],
            )],
            note: None,
        };
        let f = &crate::audit::audit(&r)[0];
        assert_eq!(
            fix(&s, f, &r.elements[f.element()], None).unwrap(),
            "fix res/layout/s.xml:20: add android:hint=\"Note\" and add android:minHeight=\"48dp\" to the <EditText>"
        );
    }

    #[test]
    fn a_flutter_element_and_a_named_control_get_no_fix() {
        let r = screen(NODES);
        let mut s = sight();
        for m in &mut s.made {
            m.exact = false;
        }
        let f = &crate::audit::audit(&r)[0];
        assert_eq!(fix(&s, f, &r.elements[f.element()], None), None);
        let mut s = sight();
        s.made[0]
            .attrs
            .push(("contentDescription".into(), "Share".into()));
        assert_eq!(fix(&s, f, &r.elements[f.element()], None), None);
    }
}
