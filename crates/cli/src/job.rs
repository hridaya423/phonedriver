//! The lines of a `do` call: a whole job in plain words, one line per step, turned into the steps a `batch` takes.

use serde_json::{Value, json};

/// The step one line stands for, as a `batch` writes it. A keyword is lower case and starts the line, so a control
/// whose own label starts with one (`Read more`) is still tapped by its label, and a label in quotes is only a label.
pub fn step(line: &str) -> Result<Value, String> {
    let line = line.trim();
    if line.is_empty() {
        return Err("a line is empty".into());
    }
    if let Some(label) = quoted(line) {
        return Ok(tap(label));
    }
    if let Some((field, values)) = line.split_once(" += ") {
        let rows: Vec<&str> = values
            .split(" | ")
            .map(plain)
            .filter(|v| !v.is_empty())
            .collect();
        return Ok(json!({
            "tool": "set",
            "fields": [{"field": plain(field), "value": rows.join("\n"), "rows": true}]
        }));
    }
    if let Some((field, value)) = line.split_once(" = ") {
        let (field, value) = (field.trim(), value.trim());
        let value = quoted(value).unwrap_or(value);
        return Ok(match field.strip_prefix("check ") {
            Some(target) => json!({"tool": "check", "target": plain(target), "equals": value}),
            None if field == "app" => json!({"tool": "launch", "app": value}),
            None => {
                json!({"tool": "set", "fields": [{"field": plain(field), "value": value}]})
            }
        });
    }
    if matches!(line, "back" | "home" | "enter") {
        return Ok(json!({"tool": "press", "key": line}));
    }
    if let Some(way) = line.strip_prefix("swipe ")
        && matches!(way, "left" | "right" | "up" | "down")
    {
        return Ok(json!({"tool": "swipe", "direction": way}));
    }
    if let Some((from, to)) = line
        .strip_prefix("drag ")
        .and_then(|way| way.rsplit_once(" to "))
    {
        return Ok(json!({"tool": "swipe", "from": plain(from), "to": plain(to)}));
    }
    if let Some(url) = line.strip_prefix("open ").filter(|to| to.contains("://")) {
        return Ok(json!({"tool": "launch", "url": url.trim()}));
    }
    if line == "read" {
        return Ok(json!({"tool": "snapshot"}));
    }
    for (word, make) in WORDS {
        if let Some(rest) = line.strip_prefix(word).map(str::trim)
            && !rest.is_empty()
        {
            return Ok(make(plain(rest)));
        }
    }
    Ok(tap(line))
}

type Make = fn(&str) -> Value;

const WORDS: &[(&str, Make)] = &[
    ("tap ", tap),
    ("open ", tap),
    (
        "hold ",
        |t| json!({"tool": "tap", "target": t, "long": 800}),
    ),
    ("select ", |t| json!({"tool": "select", "matching": t})),
    ("read each ", |t| json!({"tool": "each", "matching": t})),
    ("read ", |t| json!({"tool": "snapshot", "find": t})),
    ("check ", |t| json!({"tool": "check", "target": t})),
    ("wait for ", |t| json!({"tool": "wait", "condition": t})),
    (
        "scroll to ",
        |t| json!({"tool": "scroll", "direction": "down", "until": t}),
    ),
];

fn tap(target: &str) -> Value {
    json!({"tool": "tap", "target": target})
}

fn plain(text: &str) -> &str {
    let text = text.trim();
    quoted(text).unwrap_or(text)
}

fn quoted(text: &str) -> Option<&str> {
    text.strip_prefix('"')?
        .strip_suffix('"')
        .filter(|inner| !inner.is_empty() && !inner.contains('"'))
}
