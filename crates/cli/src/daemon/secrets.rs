//! Text a caller marked secret is masked in every reply, error and trace line from then on (decision D70).

use std::borrow::Cow;
use std::collections::VecDeque;
use std::sync::Mutex;

use phonedriver_core::raw::{NodeFlags, RawTree};
use serde_json::Value;

use super::rpc::RpcError;

pub const MASK: &str = "•••";

/// A shorter secret is masked inside other text only in the reply to the call that carried it: `12` would blank every
/// label and count that holds those digits. From then on it is masked where it is a whole text: a field's value, a
/// string of JSON, a quoted string of a snapshot (decision D1230).
const WITHIN_FROM: usize = 4;

/// The most secrets remembered at once; the one carried least lately is forgotten first (decision D1161).
const REMEMBERED_MOST: usize = 256;

/// What a call's params carry as secret: the texts to mask, and whether it holds a secret at all, also one whose text
/// the daemon is not given (a persona's password is the daemon's own; a client fills `secret_env`). The one reading
/// of the params that masking (D70), the transport check (D826) and the trace (D16) share (decision D1161).
#[derive(Debug, Default, PartialEq)]
pub struct Found {
    pub texts: Vec<String>,
    pub holds: bool,
}

/// Whether an action, a field of `set` or a `shell` call is marked secret.
pub fn marked(v: &Value) -> bool {
    v["secret"] == true || v.get("secret_env").is_some()
}

pub fn inspect(method: &str, params: &Value) -> Found {
    let mut found = Found::default();
    match method {
        "act" => walk(&params["action"], &mut found),
        "batch" => walk(&params["steps"], &mut found),
        "shell" if marked(params) => {
            found.holds = true;
            found
                .texts
                .extend(params["command"].as_str().map(str::to_string));
        }
        _ => {}
    }
    found.texts.retain(|s| !s.is_empty());
    found
}

fn walk(v: &Value, found: &mut Found) {
    match v {
        Value::Array(items) => items.iter().for_each(|v| walk(v, found)),
        Value::Object(o) => {
            if marked(v) {
                found.holds = true;
                for key in ["text", "value"] {
                    found
                        .texts
                        .extend(o.get(key).and_then(Value::as_str).map(str::to_string));
                }
            }
            if let Some(name) = o.get("persona").filter(|p| !p.is_null()) {
                found.holds = true;
                found.texts.extend(
                    name.as_str()
                        .and_then(phonedriver_core::personas::get)
                        .map(|p| p.password.to_string()),
                );
            }
            o.values().for_each(|v| walk(v, found));
        }
        _ => {}
    }
}

/// The secret texts a call carries.
pub fn carried(method: &str, params: &Value) -> Vec<String> {
    inspect(method, params).texts
}

/// The secrets the daemon was given lately, at most `REMEMBERED_MOST`. They stay in memory and are never written
/// anywhere.
#[derive(Default)]
pub struct Secrets(Mutex<Known>);

#[derive(Default)]
struct Known {
    /// The one carried last is at the back.
    order: VecDeque<String>,
    longest_first: Vec<String>,
}

impl Secrets {
    /// Remembers what a call carried and returns every text to mask, longest first, so a secret that holds another
    /// is masked whole.
    pub fn with(&self, carried: Vec<String>) -> Vec<String> {
        let mut known = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut changed = false;
        for secret in carried {
            if let Some(at) = known.order.iter().position(|s| *s == secret) {
                let again = known.order.remove(at).expect("found above");
                known.order.push_back(again);
            } else {
                if known.order.len() == REMEMBERED_MOST {
                    known.order.pop_front();
                }
                known.order.push_back(secret);
                changed = true;
            }
        }
        if changed {
            let mut sorted: Vec<String> = known.order.iter().cloned().collect();
            sorted.sort_by_key(|s| std::cmp::Reverse(s.len()));
            known.longest_first = sorted;
        }
        known.longest_first.clone()
    }

    /// `tree` without the start of a remembered secret at the end of a value the device cut, where the mask for a cut
    /// text would pass it: one or two characters, or any number with separators between them (decision D860). It
    /// is dropped where the screen is read, since only there is it known which `…` ends a cut value.
    pub fn without_cut_heads<'a>(&self, tree: &'a RawTree) -> Cow<'a, RawTree> {
        let known: Vec<String> = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .longest_first
            .iter()
            .filter(|s| !is_short(s))
            .cloned()
            .collect();
        let head = |node: &phonedriver_core::raw::RawNode| {
            let read = node
                .value
                .as_deref()
                .filter(|_| node.flags.contains(NodeFlags::CUT_VALUE))?
                .strip_suffix('…')?;
            cut_head(read, &known).map(|at| format!("{}…", &read[..at]))
        };
        if !tree.nodes.iter().any(|n| head(n).is_some()) {
            return Cow::Borrowed(tree);
        }
        let mut tree = tree.clone();
        for node in &mut tree.nodes {
            if let Some(value) = head(node) {
                node.value = Some(value);
            }
        }
        Cow::Owned(tree)
    }

    /// `text` with every remembered secret masked: for what the daemon writes to disk itself.
    pub fn masked(&self, text: &str) -> String {
        let mut text = text.to_string();
        hide_text(&mut text, &self.with(Vec::new()));
        text
    }

    /// Remembers what a field shows after `typed`, a secret, went into it, when the field shows the secret changed:
    /// its characters in order, in any case, with others between them (a card number in groups of four, a code in
    /// capitals, a phone number behind `+1`). Text that holds the secret as typed is masked already.
    pub fn shown_as(&self, typed: &str, shown: &str) {
        if !shown.contains(typed) && in_order(typed, shown) {
            self.with(vec![shown.to_string()]);
        }
    }
}

fn in_order(typed: &str, shown: &str) -> bool {
    let mut shown = shown.chars().flat_map(char::to_lowercase);
    typed
        .chars()
        .flat_map(char::to_lowercase)
        .all(|c| shown.any(|s| s == c))
}

/// Characters a field or a screen puts between the parts of a number or a code it shows.
fn is_separator(c: char) -> bool {
    c.is_whitespace() || matches!(c, '-' | '(' | ')')
}

/// A secret is matched with separators between its characters only from this many characters on: a card number,
/// a phone number or a six-digit code, not a four-digit PIN that would also match `12-34`.
const SPACED_FROM: usize = 6;

/// The characters before a cut (`…`) that begin a secret are masked when there are at least this many: fewer are
/// as likely to be the end of a word ("Loading…").
const CUT_FROM: usize = 3;

/// How a secret looks inside a JSON string (a raw tree, a fixture) and inside a quoted string of a snapshot or a
/// comparison, besides as it is.
fn forms(secret: &str) -> Vec<String> {
    let json = serde_json::to_string(secret).unwrap_or_default();
    let quoted = format!("{secret:?}");
    let rendered = phonedriver_core::render::escaped(secret);
    let mut forms = vec![
        json[1..json.len() - 1].to_string(),
        quoted[1..quoted.len() - 1].to_string(),
        rendered,
    ];
    forms.retain(|f| f != secret);
    forms.sort();
    forms.dedup();
    forms.push(secret.to_string());
    forms
}

fn is_short(secret: &str) -> bool {
    secret.chars().count() < WITHIN_FROM
}

fn hide_text(text: &mut String, secrets: &[String]) {
    for secret in secrets {
        if is_short(secret) {
            hide_whole(text, secret);
            continue;
        }
        for form in forms(secret) {
            if text.contains(form.as_str()) {
                *text = text.replace(form.as_str(), MASK);
            }
        }
        hide_spaced(text, secret);
    }
    hide_cut(text, secrets);
}

/// Masks a short `secret` where it is the whole of `text` or of a quoted string in it, as a field's value is.
fn hide_whole(text: &mut String, secret: &str) {
    for form in forms(secret) {
        if *text == form {
            *text = MASK.to_string();
            return;
        }
        for (open, close) in [("\\\"", "\\\""), ("\"", "\"")] {
            let quoted = format!("{open}{form}{close}");
            if text.contains(&quoted) {
                *text = text.replace(&quoted, &format!("{open}{MASK}{close}"));
            }
        }
    }
}

/// Masks each of `carried` under four characters inside any text of a reply: the call that carried them is the one
/// place they are masked inside other text.
pub fn hide_own(result: &mut Result<Value, RpcError>, carried: &[String]) {
    let short: Vec<String> = carried.iter().filter(|s| is_short(s)).cloned().collect();
    if short.is_empty() {
        return;
    }
    let mut within = |text: &mut String| {
        for form in short.iter().flat_map(|s| forms(s)) {
            if text.contains(form.as_str()) {
                *text = text.replace(form.as_str(), MASK);
            }
        }
    };
    match result {
        Ok(v) => each_string(v, &mut within),
        Err(e) => {
            within(&mut e.message);
            each_string(&mut e.data, &mut within);
        }
    }
}

/// Masks `secret` where it shows with separators between its characters: `4000 1234 1234 1234` for
/// `4000123412341234`.
fn hide_spaced(text: &mut String, secret: &str) {
    let core: Vec<char> = secret.chars().filter(|c| !is_separator(*c)).collect();
    if core.len() < SPACED_FROM || !text.contains(core[0]) {
        return;
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut spans = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].1 == core[0] {
            let (mut j, mut k) = (i, 0);
            while j < chars.len() && k < core.len() {
                if chars[j].1 == core[k] {
                    k += 1;
                } else if !(k > 0 && is_separator(chars[j].1)) {
                    break;
                }
                j += 1;
            }
            if k == core.len() {
                spans.push((chars[i].0, chars.get(j).map_or(text.len(), |c| c.0)));
                i = j;
                continue;
            }
        }
        i += 1;
    }
    for (start, end) in spans.into_iter().rev() {
        text.replace_range(start..end, MASK);
    }
}

/// Where the longest end of `read`, a value the device cut, that begins one of `secrets` starts. `None` when no end
/// does, or when the mask for a cut text takes that end as it is.
fn cut_head(read: &str, secrets: &[String]) -> Option<usize> {
    let from = secrets.iter().filter_map(|s| spaced_head(read, s)).min()?;
    let end = &read[from..];
    let masked = end.chars().count() >= CUT_FROM && secrets.iter().any(|s| s.starts_with(end));
    (!masked).then_some(from)
}

/// Where the longest end of `read` that begins `secret`, short of all of it, starts, separators aside.
fn spaced_head(read: &str, secret: &str) -> Option<usize> {
    let core: Vec<char> = secret.chars().filter(|c| !is_separator(*c)).collect();
    let first = *core.first()?;
    read.match_indices(first).map(|(at, _)| at).find(|&at| {
        let mut matched = 0;
        read[at..].chars().filter(|c| !is_separator(*c)).all(|c| {
            matched += 1;
            matched < core.len() && c == core[matched - 1]
        })
    })
}

/// Masks the start of a secret just before a `…` where phonedriver or the device cut a long text: the rest of the
/// secret was cut off, so no whole secret is there to match.
fn hide_cut(text: &mut String, secrets: &[String]) {
    if !text.contains('…') {
        return;
    }
    let cuts: Vec<usize> = text.match_indices('…').map(|(at, _)| at).collect();
    for at in cuts.into_iter().rev() {
        let before = &text[..at];
        let longest = secrets
            .iter()
            .filter(|s| !is_short(s))
            .flat_map(|s| forms(s.as_str()))
            .filter_map(|form| {
                let chars: Vec<(usize, char)> = form.char_indices().collect();
                (CUT_FROM..chars.len())
                    .rev()
                    .map(|n| &form[..chars[n].0])
                    .find(|head| before.ends_with(head))
                    .map(str::len)
            })
            .max();
        if let Some(len) = longest {
            text.replace_range(at - len..at, MASK);
        }
    }
}

/// `text` with each of `secrets` masked as the daemon masks them: for text a client makes from what the screen
/// shows, with the secrets it typed itself.
pub fn masked_with(text: &str, secrets: &[String]) -> String {
    let mut secrets = secrets.to_vec();
    secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let mut text = text.to_string();
    hide_text(&mut text, &secrets);
    text
}

/// Masks `secrets` in every string of `value`. A screenshot's pixels (`data_b64`) are left as they are.
pub fn hide_value(value: &mut Value, secrets: &[String]) {
    each_string(value, &mut |s| hide_text(s, secrets));
}

fn each_string(value: &mut Value, f: &mut impl FnMut(&mut String)) {
    match value {
        Value::String(s) => f(s),
        Value::Array(items) => items.iter_mut().for_each(|v| each_string(v, f)),
        Value::Object(fields) => {
            for (key, v) in fields {
                if key != "data_b64" {
                    each_string(v, f);
                }
            }
        }
        _ => {}
    }
}

/// Makes each saved step that would send one of `secrets` a step a person does: kept with the mask in its place, a
/// replay sent the mask (decision D749). A typed secret is no such step: it is kept without its text.
pub fn left_to_a_person(steps: &mut Value, secrets: &[String]) {
    for step in steps.as_array_mut().into_iter().flatten() {
        let mut shown = step["params"].clone();
        hide_value(&mut shown, secrets);
        if shown != step["params"] {
            let did = match step["summary"].as_str() {
                Some(summary) => summary.to_string(),
                None => format!("{} {shown}", step["method"].as_str().unwrap_or("a step")),
            };
            *step = super::journal::manual(&format!(
                "{did}: this held text given with `--secret`, which no file keeps; do it again"
            ));
        }
    }
}

/// Masks `secrets` in every string of a reply or an error. A screenshot's pixels (`data_b64`) are left as they are.
pub fn hide(result: &mut Result<Value, RpcError>, secrets: &[String]) {
    if secrets.is_empty() {
        return;
    }
    match result {
        Ok(v) => hide_value(v, secrets),
        Err(e) => {
            hide_text(&mut e.message, secrets);
            hide_value(&mut e.data, secrets);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_start_of_a_secret_that_ends_a_cut_value_is_dropped_where_the_mask_would_pass_it() {
        let secrets = Secrets::default();
        secrets.with(vec!["Zq9vTk".into(), "4000123412341234".into()]);
        let read = |value: &str| {
            let units: Vec<u16> = value.encode_utf16().collect();
            let padded = format!("{}{value}", "x".repeat(512 - units.len()));
            let tree = RawTree::from_ios_json(&format!(
                r#"{{"nodes":[{{"p":-1,"cls":"XCUIElementTypeTextView","sd":{},"b":[0,0,100,40],"f":"vVe"}}]}}"#,
                serde_json::json!(padded)
            ))
            .unwrap();
            let kept = secrets.without_cut_heads(&tree).nodes[0]
                .value
                .clone()
                .unwrap();
            kept.trim_start_matches('x').to_string()
        };
        assert_eq!(read("=Z"), "=…");
        assert_eq!(read("=Zq"), "=…");
        // Three characters and more are the mask's, which shows that it took something.
        assert_eq!(read("=Zq9"), "=Zq9…");
        assert_eq!(read("=4000 12"), "=…");
        assert_eq!(read("=4000-1234-1"), "=…");
        assert_eq!(read("=4"), "=…");
        assert_eq!(read("=Zx"), "=Zx…");
        let whole = "x".repeat(511) + "Z";
        let android = RawTree::from_android_json(
            &format!(
                r#"{{"windows":[],"nodes":[{{"p":-1,"w":1,"cls":"android.widget.EditText","text":"{whole}","b":[0,0,100,40],"f":"vVeE"}}]}}"#
            ),
            phonedriver_core::geometry::Scale { density: 1.0 },
        )
        .unwrap();
        assert_eq!(
            secrets.without_cut_heads(&android).nodes[0].value,
            Some(whole)
        );
    }

    #[test]
    fn a_secret_is_masked_in_later_replies_and_errors_but_not_in_a_screenshots_pixels() {
        let secrets = Secrets::default();
        let carried = carried(
            "act",
            &json!({"action": {"kind": "type", "text": "hunter2!", "secret": true}}),
        );
        assert_eq!(carried, ["hunter2!"]);
        secrets.with(carried);
        let later = secrets.with(Vec::new());
        let mut reply = Ok(
            json!({"text": "@e1 textbox \"Note\" \"hunter2!\"", "elements": [{"value": "say hunter2! twice"}], "data_b64": "hunter2!"}),
        );
        hide(&mut reply, &later);
        assert_eq!(
            reply.unwrap(),
            json!({"text": "@e1 textbox \"Note\" \"•••\"", "elements": [{"value": "say ••• twice"}], "data_b64": "hunter2!"})
        );
        let mut error = Err(RpcError::new(
            1,
            "no field named hunter2!",
            json!({"hint": "hunter2!"}),
        ));
        hide(&mut error, &later);
        let error = error.unwrap_err();
        assert_eq!(error.message, "no field named •••");
        assert_eq!(error.data, json!({"hint": "•••"}));
    }

    #[test]
    fn a_secret_cut_short_before_an_ellipsis_is_masked_up_to_the_cut() {
        let secrets = Secrets::default();
        secrets.with(vec!["ABCDEFGHIJ-tail".into()]);
        assert_eq!(secrets.masked("out: xxABCDEFGH…"), "out: xx•••…");
        assert_eq!(
            secrets.masked("\"xxABC…(+9 chars)\""),
            "\"xx•••…(+9 chars)\""
        );
        assert_eq!(secrets.masked("Loading…"), "Loading…");
        assert_eq!(secrets.masked("xxAB…"), "xxAB…");
    }

    #[test]
    fn a_secret_with_a_tab_or_a_direction_mark_is_masked_as_a_quoted_string_writes_it() {
        let secret = "pa\tss\u{202e}word";
        let line = format!("@e1 textfield {}", phonedriver_core::render::quote(secret));
        let said = masked_with(&line, &[secret.to_string()]);
        assert_eq!(said, format!("@e1 textfield \"{MASK}\""));
    }

    #[test]
    fn a_secret_is_masked_escaped_as_json_or_a_quoted_string_and_spaced_out() {
        let secrets = Secrets::default();
        secrets.with(vec![r#"pa"ss\word"#.into(), "4000123412341234".into()]);
        assert_eq!(
            secrets.masked(r#"{"text":"pa\"ss\\word"}"#),
            r#"{"text":"•••"}"#
        );
        assert_eq!(
            secrets.masked("card 4000 1234 1234 1234, or (4000) 1234-1234-1234."),
            "card •••, or (•••."
        );
        assert_eq!(secrets.masked("4000 1234"), "4000 1234");
    }

    #[test]
    fn a_field_that_shows_a_secret_changed_is_remembered_and_one_that_shows_other_text_is_not() {
        let secrets = Secrets::default();
        secrets.shown_as("kqxwz7pl4", "+1 (KQX) WZ7-PL4");
        secrets.shown_as("kqxwz7pl4", "Card number");
        secrets.shown_as("kqxwz7pl4", "•••••••••");
        assert_eq!(
            secrets.masked("+1 (KQX) WZ7-PL4 · Card number"),
            "••• · Card number"
        );
        assert_eq!(secrets.with(Vec::new()).len(), 1);
    }

    #[test]
    fn a_secret_inside_a_longer_one_does_not_uncover_the_rest_of_it() {
        let secrets = Secrets::default();
        secrets.with(vec!["4821".into()]);
        let all = secrets.with(vec!["pin-4821-end".into()]);
        let mut reply = Ok(json!("typed pin-4821-end, then 4821"));
        hide(&mut reply, &all);
        assert_eq!(reply.unwrap(), json!("typed •••, then •••"));
    }

    #[test]
    fn the_oldest_secret_is_forgotten_past_the_most_and_one_carried_again_is_kept() {
        let secrets = Secrets::default();
        let nth = |i: usize| format!("secret-{i:04}");
        secrets.with(vec![nth(0)]);
        for i in 1..REMEMBERED_MOST {
            secrets.with(vec![nth(i)]);
        }
        secrets.with(vec![nth(0)]);
        let all = secrets.with(vec![nth(REMEMBERED_MOST)]);
        assert_eq!(all.len(), REMEMBERED_MOST);
        assert!(all.contains(&nth(0)), "carried again, so kept");
        assert!(!all.contains(&nth(1)), "the one carried least lately");
        assert!(all.contains(&nth(REMEMBERED_MOST)));
        let again = secrets.with(Vec::new());
        assert_eq!(again, all);
        assert!(again.windows(2).all(|w| w[0].len() >= w[1].len()));
    }

    #[test]
    fn one_reading_finds_typed_text_secret_fields_personas_shell_and_filled_secrets() {
        let password = phonedriver_core::personas::get("leap-day")
            .unwrap()
            .password;
        let set = json!({"kind": "set", "persona": "leap-day", "fields": [
            {"field": "Card", "value": "4000123412341234", "secret": true},
            {"field": "Name", "value": "Plain Name"}]});
        let found = inspect("act", &json!({"action": set}));
        assert!(found.holds);
        assert_eq!(found.texts, [password, "4000123412341234"]);
        let unknown = inspect(
            "act",
            &json!({"action": {"kind": "set", "persona": "nobody"}}),
        );
        assert_eq!(
            unknown,
            Found {
                texts: Vec::new(),
                holds: true
            }
        );
        let filled = inspect(
            "batch",
            &json!({"steps": [{"kind": "type", "text": "{{pw}}", "secret_env": "PW"}]}),
        );
        assert!(filled.holds);
        let nested = inspect(
            "batch",
            &json!({"steps": [{"together": [{"kind": "type", "text": "deep-secret", "secret": true, "into": {"text": "Password"}}]}]}),
        );
        assert_eq!(nested.texts, ["deep-secret"]);
        let plain = inspect(
            "batch",
            &json!({"steps": [{"kind": "type", "text": "hello"}, {"kind": "tap", "target": {"text": "OK"}}]}),
        );
        assert_eq!(plain, Found::default());
        assert!(inspect("shell", &json!({"command": "id", "secret": true})).holds);
        assert!(!inspect("shell", &json!({"command": "id"})).holds);
        assert_eq!(
            inspect("env", &json!({"secret": true, "text": "x"})),
            Found::default()
        );
    }

    #[test]
    fn a_short_secret_is_masked_inside_text_in_its_own_reply_and_after_only_as_a_whole_text() {
        let secrets = Secrets::default();
        let code = carried(
            "act",
            &json!({"action": {"kind": "type", "text": "4X7", "secret": true}}),
        );
        let own = secrets.with(code.clone());
        let mut reply = Ok(
            json!({"text": "@e1 textbox \"CVV\" \"4X7\"", "said": "failed: 4X7", "value": "4X7"}),
        );
        hide(&mut reply, &own);
        hide_own(&mut reply, &code);
        assert_eq!(
            reply.unwrap(),
            json!({"text": "@e1 textbox \"CVV\" \"•••\"", "said": "failed: •••", "value": "•••"})
        );
        let later = secrets.with(Vec::new());
        let mut reply = Ok(json!({
            "text": "@e1 textbox \"CVV\" \"4X7\"\n@e2 text \"Order 4X7-21\"",
            "elements": [{"value": "4X7"}, {"label": "4X7 left"}],
            "raw": "{\"text\":\"4X7\"}",
        }));
        hide(&mut reply, &later);
        assert_eq!(
            reply.unwrap(),
            json!({
                "text": "@e1 textbox \"CVV\" \"•••\"\n@e2 text \"Order 4X7-21\"",
                "elements": [{"value": "•••"}, {"label": "4X7 left"}],
                "raw": "{\"text\":\"•••\"}",
            })
        );
        assert_eq!(secrets.masked("4X7"), MASK);
        assert_eq!(secrets.masked("Loading 4X…"), "Loading 4X…");
        assert!(
            carried(
                "act",
                &json!({"action": {"kind": "type", "text": "", "secret": true}})
            )
            .is_empty()
        );
        assert_eq!(
            carried(
                "batch",
                &json!({"steps": [{"kind": "type", "text": "one-secret", "secret": true}, {"kind": "type", "text": "plain"}]})
            ),
            ["one-secret"]
        );
    }
}
