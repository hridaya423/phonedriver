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
