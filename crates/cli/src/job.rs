//! The lines of a `do` call: a whole job in plain words, one line per step, turned into the steps a `batch` takes.

use serde_json::{Value, json};

/// The step one line stands for, as a `batch` writes it. A keyword is lower case and starts the line, so a control
/// whose own label starts with one (`Read more`) is still tapped by its label, and a label in quotes is only a label.
pub fn step(line: &str) -> Result<Value, String> {
    let line = line.trim();
    // As a read of a web page writes a control: `[Save]`, `[Size = Large]`.
    let line = line
        .strip_prefix('[')
        .and_then(|l| l.strip_suffix(']'))
        .filter(|l| !l.contains(['[', ']']))
        .map_or(line, str::trim);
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
        let (field, value) = (without_verb(field.trim()), value.trim());
        let value = quoted(value).unwrap_or(value);
        if let Some(field) = secret(field) {
            return Ok(json!({
                "tool": "set",
                "fields": [{"field": plain(field), "value": value, "secret": true}]
            }));
        }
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
    if let Some((way, until)) = line
        .strip_prefix("scroll ")
        .and_then(|rest| rest.split_once(" to "))
        && matches!(way, "left" | "right" | "up" | "down")
    {
        return Ok(json!({"tool": "scroll", "direction": way, "until": plain(until)}));
    }
    if let Some(way) = line.strip_prefix("scroll ")
        && matches!(way, "left" | "right" | "up" | "down")
    {
        return Ok(json!({"tool": "scroll", "direction": way}));
    }
    for (word, way) in [("zoom in", "out"), ("zoom out", "in")] {
        let at = line
            .strip_prefix(word)
            .filter(|at| at.is_empty() || at.starts_with(' '));
        if let Some(at) = at.map(|at| at.trim_start_matches(" at ").trim()) {
            let mut step = json!({"tool": "swipe", "pinch": way, "distance": 0.25});
            if !at.is_empty() {
                step["from"] = json!(plain(at));
            }
            return Ok(step);
        }
    }
    if let Some(way) = line.strip_prefix("draw ") {
        let mut finger: Vec<Value> = Vec::new();
        let (mut last, mut t) = (None::<(f64, f64)>, 0.0);
        for point in way.split_whitespace() {
            let Some((x, y)) = point
                .split_once(',')
                .and_then(|(x, y)| Some((x.parse::<f64>().ok()?, y.parse::<f64>().ok()?)))
            else {
                return Err(format!(
                    "`draw` takes points like `draw 100,200 120,210 140,200`, not {point:?}"
                ));
            };
            let (a, b) = last.unwrap_or((x, y));
            // Observed in Fossify Paint: a curve is drawn to the middle between two touches, so far points cut the
            // corners, and a stroke that ends where it arrives lacks its last piece.
            let parts = ((x - a).hypot(y - b) / DRAW_STEP).ceil().max(1.0);
            for part in 1..=parts as u32 {
                let along = f64::from(part) / parts;
                t += if last.is_some() { DRAW_STEP } else { 0.0 };
                finger.push(
                    json!({"x": a + (x - a) * along, "y": b + (y - b) * along, "t_ms": t as u32}),
                );
            }
            last = Some((x, y));
        }
        if let Some(end) = finger.last().cloned() {
            let mut held = end;
            held["t_ms"] = json!((t + DRAW_STEP) as u32);
            finger.push(held);
        }
        if way.split_whitespace().count() < 2 {
            return Err("`draw` needs two points or more".into());
        }
        return Ok(json!({"tool": "gesture", "fingers": [finger]}));
    }
    if let Some((from, to)) = line
        .strip_prefix("drag ")
        .and_then(|way| way.rsplit_once(" to "))
    {
        return Ok(json!({"tool": "swipe", "from": plain(from), "to": plain(to)}));
    }
    for (word, way) in [(" before ", "before"), (" after ", "after")] {
        if let Some((what, other)) = line
            .strip_prefix("move ")
            .and_then(|all| all.split_once(word))
        {
            return Ok(json!({"tool": "move", "matching": plain(what), way: plain(other)}));
        }
    }
    if let Some(panel) = line.strip_prefix("open ")
        && let Some((_, key)) = PANELS
            .iter()
            .find(|(name, _)| panel.trim().eq_ignore_ascii_case(name))
    {
        return Ok(json!({"tool": "press", "key": key}));
    }
    if let Some(url) = line.strip_prefix("open ").filter(|to| to.contains("://")) {
        return Ok(json!({"tool": "launch", "url": url.trim()}));
    }
    if matches!(line, "screenshot" | "picture") {
        return Ok(json!({"tool": "picture"}));
    }
    if line == "look around" {
        return Ok(json!({"tool": "around"}));
    }
    if let Some((point, part)) = line.split_once(" on part ")
        && let Some((x, y)) = point.trim_start_matches("tap ").split_once(',')
        && let (Ok(x), Ok(y), Ok(part)) = (
            x.trim().parse::<f64>(),
            y.trim().parse::<f64>(),
            part.trim().parse::<u32>(),
        )
    {
        return Ok(json!({"tool": "on_part", "part": part, "x": x, "y": y}));
    }
    if let Some(time) = line.strip_prefix("wait").map(str::trim)
        && !time.contains(|c: char| c.is_alphabetic() && !"secondsm".contains(c))
        && (time.is_empty() || time.starts_with(|c: char| c.is_ascii_digit()))
    {
        return Ok(json!({"tool": "wait", "condition": "settled"}));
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

/// `type First name = Ada` names the field `First name`; `Type of event = Party` is a label.
fn without_verb(field: &str) -> &str {
    ["type ", "set ", "enter ", "fill in ", "fill "]
        .iter()
        .find_map(|verb| field.strip_prefix(verb))
        .map(str::trim)
        .filter(|rest| !rest.is_empty() && !rest.starts_with("of "))
        .unwrap_or(field)
}

/// What follows `secret ` in `secret Password = …`.
pub fn secret(line: &str) -> Option<&str> {
    let (word, rest) = line.trim_start().split_once(' ')?;
    word.eq_ignore_ascii_case("secret").then_some(rest)
}

/// A stroke's touches are this far apart, in points and in ms: an app reads them once a frame.
const DRAW_STEP: f64 = 16.0;

/// The panels a pull from the top edge opens, and the button that opens each.
const PANELS: &[(&str, &str)] = &[
    ("quick settings", "quick_settings"),
    ("notifications", "notifications"),
    ("notification shade", "notifications"),
];

type Make = fn(&str) -> Value;

const WORDS: &[(&str, Make)] = &[
    ("tap ", tap),
    ("type ", |t| json!({"tool": "type", "text": t})),
    ("open ", |t| json!({"tool": "open", "what": t})),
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
