//! Accessibility fixes in the code's own words (decision D500): for a finding of `snapshot --audit` on an element
//! whose source line is known, the one change that makes the finding go away. It is printed and never applied, and
//! only when the change is certain: a layout attribute the layout does not have, a size the layout writes as a
//! number or as `wrap_content`, or a semantics name for a Compose call with no name (decision D903). Anything else,
//! a Compose call's size among them (its other modifiers decide what a size modifier does), and every element a
//! Flutter or React Native build placed, leaves the finding as it is.

use std::path::Path;

use crate::audit::{ANDROID_TARGET, Finding};
use crate::element::{Element, Role};
use crate::sight::{Made, Sight};

/// The fix for `finding`, as `fix <file>:<line>: <what to change>`.
pub fn fix(sight: &Sight, finding: &Finding, e: &Element, folder: Option<&Path>) -> Option<String> {
    let (i, _) = sight.locate(e).ok()?;
    let m = &sight.made[i];
    let change = match finding {
        Finding::Unnamed(..) if m.boxed => compose_name(sight, m, e)?,
        _ if !m.exact => return None,
        Finding::Unnamed(..) => layout_unnamed(m, e)?,
        Finding::SmallTarget(..) => layout_size(m, e)?,
    };
    Some(format!(
        "fix {}:{}: {change}",
        sight.shown(&m.file, folder),
        m.line
    ))
}

/// A name for a Compose call (decision D907). A call in a loop draws one element per item, and a text field takes a
/// label, which TalkBack reads with the text typed into it; a field without a `label` parameter gets no fix.
fn compose_name(sight: &Sight, m: &Made, e: &Element) -> Option<String> {
    let field = matches!(
        e.role,
        Role::TextField | Role::SearchField | Role::SecureField
    );
    let looped = m.repeats
        || sight
            .made
            .iter()
            .filter(|o| o.boxed && o.file == m.file && o.line == m.line)
            .nth(1)
            .is_some();
    if looped {
        let how = if field {
            "label = { Text(...) }"
        } else {
            "Modifier.semantics { contentDescription = ... } to its modifier"
        };
        return Some(format!(
            "the {} runs once for each item of its loop, so one fixed name would name every one alike: add {how}, \
             built from the item",
            m.widget
        ));
    }
    let name = Some(suggestion(e, m)).filter(|n| !n.is_empty());
    if field {
        return ["TextField", "OutlinedTextField"]
            .contains(&m.widget.as_str())
            .then(|| {
                let name = name.unwrap_or_else(|| "<what to type>".into());
                format!(
                    "give the {} a label: label = {{ Text(\"{name}\") }}",
                    m.widget
                )
            });
    }
    let name = name.unwrap_or_else(|| "<what it does>".into());
    Some(format!(
        "add Modifier.semantics {{ contentDescription = \"{name}\" }} to the {}'s modifier",
        m.widget
    ))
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
    text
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
    let (a, blank) = if field {
        ("hint", "<what to type>")
    } else {
        ("contentDescription", "<what it does>")
    };
    let name = Some(suggestion(e, m)).filter(|n| !n.is_empty());
    Some(format!(
        "add android:{a}=\"{}\" to the <{}>",
        name.as_deref().unwrap_or(blank),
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
        {"p":0,"w":1,"cls":"android.view.View","b":[200,600,248,648],"f":"vVe","a":["tap"]}"#;

    fn sight() -> Sight {
        Sight {
            framework: "Android layouts".into(),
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
            ],
            note: None,
            drawn: None,
        }
    }

    fn fixes() -> Vec<String> {
        let r = screen(NODES);
        let s = sight();
        crate::audit::audit(&r)
            .iter()
            .map(|f| {
                fix(&s, f, &r.elements[f.element()], None)
                    .unwrap_or_else(|| format!("none for {}", f.line()))
            })
            .collect()
    }

    #[test]
    fn a_layout_finding_gets_the_attribute_that_ends_it_and_a_sure_size_and_nothing_else() {
        let got = fixes();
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
    fn an_element_no_layout_places_gets_no_fix() {
        let got = fixes();
        assert_eq!(got.len(), 5);
        assert!(got[4].starts_with("none for"), "{}", got[4]);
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
            drawn: None,
        };
        let f = &crate::audit::audit(&r)[0];
        assert_eq!(
            fix(&s, f, &r.elements[f.element()], None).unwrap(),
            "fix res/layout/s.xml:20: add android:hint=\"Note\" and add android:minHeight=\"48dp\" to the <EditText>"
        );
    }

    #[test]
    fn an_unnamed_compose_control_gets_a_semantics_name_at_its_call_and_a_small_one_no_fix() {
        let r = screen(
            r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,400,800],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.view.View","id":"compose_switch","b":[20,100,80,148],"f":"vVe","a":["tap"]},
            {"p":0,"w":1,"cls":"android.view.View","text":"Go","b":[20,300,44,324],"f":"vVe","a":["tap"]}"#,
        );
        let call = |widget: &str, line, b: [f32; 4]| Made {
            widget: widget.into(),
            file: "ComposeScreen.kt".into(),
            line,
            bounds: Some(crate::geometry::Rect {
                x: b[0],
                y: b[1],
                w: b[2] - b[0],
                h: b[3] - b[1],
            }),
            boxed: true,
            ..Made::default()
        };
        let s = Sight {
            framework: "Compose".into(),
            root: String::new(),
            made: vec![
                call("Switch", 73, [20., 100., 80., 148.]),
                call("Button", 80, [20., 300., 44., 324.]),
            ],
            note: None,
            drawn: None,
        };
        let got: Vec<Option<String>> = crate::audit::audit(&r)
            .iter()
            .map(|f| fix(&s, f, &r.elements[f.element()], None))
            .collect();
        assert_eq!(
            got,
            [
                Some(
                    "fix ComposeScreen.kt:73: add Modifier.semantics { contentDescription = \"Compose switch\" } to the Switch's modifier"
                        .into()
                ),
                None
            ]
        );
    }

    #[test]
    fn a_compose_call_in_a_loop_gets_no_one_name_and_a_field_gets_a_label() {
        let r = screen(
            r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,400,800],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.view.View","id":"compose_switch","b":[20,100,80,148],"f":"vVe","a":["tap"]},
            {"p":0,"w":1,"cls":"android.view.View","id":"compose_switch_2","b":[100,100,160,148],"f":"vVe","a":["tap"]},
            {"p":0,"w":1,"cls":"android.view.View","b":[20,200,80,248],"f":"vVe","a":["tap"]},
            {"p":0,"w":1,"cls":"android.widget.EditText","b":[20,300,380,360],"f":"vVeE","a":["tap","set_text"]},
            {"p":0,"w":1,"cls":"android.widget.EditText","b":[20,400,380,460],"f":"vVeE","a":["tap","set_text"]}"#,
        );
        let call = |widget: &str, line, b: [f32; 4], repeats| Made {
            widget: widget.into(),
            file: "ComposeScreen.kt".into(),
            line,
            bounds: Some(crate::geometry::Rect {
                x: b[0],
                y: b[1],
                w: b[2] - b[0],
                h: b[3] - b[1],
            }),
            boxed: true,
            repeats,
            ..Made::default()
        };
        let s = Sight {
            framework: "Compose".into(),
            root: String::new(),
            made: vec![
                call("Switch", 73, [20., 100., 80., 148.], true),
                call("Switch", 73, [100., 100., 160., 148.], true),
                call("IconButton", 80, [20., 200., 80., 248.], false),
                call("TextField", 90, [20., 300., 380., 360.], false),
                call("BasicTextField", 95, [20., 400., 380., 460.], false),
            ],
            note: None,
            drawn: None,
        };
        let got: Vec<Option<String>> = crate::audit::audit(&r)
            .iter()
            .filter(|f| matches!(f, Finding::Unnamed(..)))
            .map(|f| fix(&s, f, &r.elements[f.element()], None))
            .collect();
        let each = "fix ComposeScreen.kt:73: the Switch runs once for each item of its loop, so one fixed name \
                    would name every one alike: add Modifier.semantics { contentDescription = ... } to its modifier, \
                    built from the item";
        assert_eq!(
            got,
            [
                Some(each.into()),
                Some(each.into()),
                Some(
                    "fix ComposeScreen.kt:80: add Modifier.semantics { contentDescription = \"<what it does>\" } to \
                     the IconButton's modifier"
                        .into()
                ),
                Some(
                    "fix ComposeScreen.kt:90: give the TextField a label: label = { Text(\"<what to type>\") }"
                        .into()
                ),
                None
            ]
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
