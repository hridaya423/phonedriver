//! Per-session trace files (architecture 5). Typed text is never written, only its length.

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use super::rpc::RpcError;

/// What a trace may hold beyond the defaults: observation text and text targets (`full`), and screenshots (`screens`).
#[derive(Debug, Clone, Copy, Default)]
pub struct TraceOptions {
    pub full: bool,
    pub screens: bool,
}

struct Open {
    file: File,
    stem: String,
    shots: u32,
}

pub struct Traces {
    dir: PathBuf,
    options: TraceOptions,
    files: Mutex<HashMap<String, Open>>,
}

impl Traces {
    pub fn new(dir: PathBuf, options: TraceOptions) -> Traces {
        Traces {
            dir,
            options,
            files: Mutex::default(),
        }
    }

    pub fn close(&self, session: &str) {
        self.files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(session);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record(
        &self,
        session: &str,
        method: &str,
        params: &Value,
        device: Option<&str>,
        result: &Result<Value, RpcError>,
        took: Duration,
        phases: &[(&'static str, u32)],
        settles: &[Value],
        secrets: &[String],
    ) {
        let (ok, reply, settle_ms) = match result {
            Ok(v) if method == "shell" => (
                true,
                format!(
                    "exit {}, {} output chars",
                    v["exit"],
                    v["output"].as_str().map_or(0, |o| o.chars().count())
                ),
                v["action"]["settle_ms"].as_u64(),
            ),
            Ok(_) if method == "check" && !self.options.full => (true, "checked".into(), None),
            Err(e) if method == "check" && !self.options.full => (
                false,
                e.data["code_name"].as_str().unwrap_or("failed").to_string(),
                None,
            ),
            Ok(v)
                if method == "batch"
                    && !self.options.full
                    && v["summary"]
                        .as_str()
                        .is_some_and(|s| s.starts_with(crate::wire::READ)) =>
            {
                (
                    true,
                    crate::wire::READ.trim_end().into(),
                    v["settle_ms"].as_u64(),
                )
            }
            Ok(v) => (
                true,
                v["summary"].as_str().unwrap_or(method).to_string(),
                v["settle_ms"].as_u64(),
            ),
            Err(e) => (false, e.message.clone(), None),
        };
        let at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let mut params = sanitize(method, params, self.options.full);
        super::secrets::hide_value(&mut params, secrets);
        let mut line = json!({
            "t": at, "session": session, "method": method,
            "params": params,
            "ok": ok, "reply": reply, "ms": took.as_millis() as u64, "settle_ms": settle_ms,
        });
        if let Some(device) = device {
            line["device"] = json!(device);
        }
        if !phases.is_empty() {
            let mut summed = std::collections::BTreeMap::<&str, u64>::new();
            for (k, v) in phases {
                *summed.entry(k).or_default() += u64::from(*v);
            }
            line["phases"] = summed
                .into_iter()
                .map(|(k, v)| (k.to_string(), json!((v as f64 / 100.0).round() / 10.0)))
                .collect();
        }
        if method == "act"
            && let Ok(v) = result
            && let Some(changed) = v["changed"].as_bool()
        {
            line["changed"] = json!(changed);
        }
        if matches!(method, "act" | "batch" | "wait")
            && let Ok(v) = result
            && v["changed"] == true
            && v["observation"]["kind"] == "full"
        {
            line["new_screen"] = json!(true);
        }
        let (remarks, settles): (Vec<&Value>, Vec<&Value>) =
            settles.iter().partition(|v| v.get("remark").is_some());
        if !remarks.is_empty() {
            let mut said = json!(remarks.iter().map(|v| &v["remark"]).collect::<Vec<_>>());
            super::secrets::hide_value(&mut said, secrets);
            line["remarks"] = said;
        }
        let (claims, settles): (Vec<&Value>, Vec<&Value>) = settles
            .into_iter()
            .partition(|v| v.get("claimed").is_some());
        if !claims.is_empty() {
            let mut kept = json!(claims.iter().map(|v| &v["claimed"]).collect::<Vec<_>>());
            super::secrets::hide_value(&mut kept, secrets);
            line["claims"] = kept;
        }
        let (touches, settles): (Vec<&Value>, Vec<&Value>) =
            settles.into_iter().partition(|v| v.get("touch").is_some());
        if !touches.is_empty() {
            line["touches"] = json!(touches.iter().map(|v| &v["touch"]).collect::<Vec<_>>());
        }
        if self.options.full && !settles.is_empty() {
            line["settles"] = json!(settles);
        }
        if self.options.full
            && let Ok(v) = result
            && let Some(text) = v["text"]
                .as_str()
                .or_else(|| v["observation"]["text"].as_str())
                .filter(|t| !t.is_empty())
        {
            line["observation"] = json!(text);
        }
        let mut files = self.files.lock().unwrap_or_else(|e| e.into_inner());
        if !files.contains_key(session) {
            let stem = ulid::Ulid::generate().to_string();
            match self.create(&format!("{stem}.jsonl")) {
                Ok(file) => {
                    files.insert(
                        session.to_string(),
                        Open {
                            file,
                            stem,
                            shots: 0,
                        },
                    );
                }
                Err(_) => return,
            }
        }
        let Some(open) = files.get_mut(session) else {
            return;
        };
        if self.options.screens
            && let Ok(v) = result
            && let Some(path) = v["path"].as_str().filter(|_| method == "screenshot")
        {
            open.shots += 1;
            let name = format!("{}-{}.png", open.stem, open.shots);
            if std::fs::read(path)
                .and_then(|bytes| self.create(&name)?.write_all(&bytes))
                .is_ok()
            {
                line["screen"] = json!(name);
            }
        }
        let _ = writeln!(open.file, "{line}");
    }

    fn create(&self, name: &str) -> std::io::Result<File> {
        crate::private::dir(&self.dir)?;
        crate::private::options()
            .write(true)
            .create_new(true)
            .open(self.dir.join(name))
    }
}

/// The request as the trace keeps it. Typed text and the clipboard text become their lengths whatever the flags say,
/// because a `SecureField` is only known to the actor and not on every error path. Text targets are copies of what
/// the screen shows, so they follow `full`. A URL loses its query and fragment, where tokens live.
fn length(key: &str, v: &Value) -> Value {
    json!({ key: v.as_str().map_or(0, |s| s.chars().count()) })
}

fn hide_text(t: &mut Value, full: bool) {
    if !full && let Some(s) = t.get("text") {
        t["text"] = length("text_len", s);
    }
}

fn hide_condition(condition: &mut Value, full: bool) {
    if !condition.is_object() {
        return;
    }
    for key in ["appears", "gone"] {
        hide_text(&mut condition[key], full);
    }
    for kind in ["log", "notification"] {
        if !full && let Some(s) = condition[kind].get("pattern") {
            condition[kind]["pattern"] = length("pattern_len", s);
        }
    }
}

fn hide_action(action: &mut Value, full: bool) {
    let secret = super::secrets::marked(action);
    if action["kind"] == "type"
        && let Some(text) = action.get("text").cloned()
    {
        action["text"] = length(if secret { "secret_len" } else { "text_len" }, &text);
    }
    if action["kind"] == "set" {
        for f in action["fields"].as_array_mut().into_iter().flatten() {
            let secret = super::secrets::marked(f);
            if let Some(value) = f.get("value").cloned() {
                f["value"] = length(if secret { "secret_len" } else { "text_len" }, &value);
            }
            hide_text(&mut f["field"], full);
        }
    }
    if let Some(url) = action["url"].as_str() {
        let end = url.find(['?', '#']).unwrap_or(url.len());
        action["url"] = json!(&url[..end]);
    }
    if let Some(expected) = action.get("equals").filter(|_| !full).cloned() {
        action["equals"] = length("text_len", &expected);
    }
    if action["kind"] == "snapshot"
        && let Some(find) = action.get("find").filter(|_| !full).cloned()
    {
        action["find"] = length("text_len", &find);
    }
    for key in ["target", "into", "from", "to", "at", "in", "until"] {
        hide_text(&mut action[key], full);
    }
}

pub(super) fn sanitize(method: &str, params: &Value, full: bool) -> Value {
    let mut p = params.clone();
    if let Some(o) = p.as_object_mut() {
        o.remove("session");
    }
    match method {
        "act" => {
            hide_action(&mut p["action"], full);
            if let Some(next) = p.get_mut("next") {
                hide_text(&mut next["target"], full);
            }
        }
        "wait" => hide_condition(&mut p["condition"], full),
        "check" => hide_action(&mut p, full),
        "where" => hide_text(&mut p["target"], full),
        "assert" => {
            if let Some(o) = p.as_object_mut() {
                o.remove("baseline_png");
            }
            if !full && let Some(s) = p.get("text").cloned() {
                p["text"] = length("text_len", &s);
            }
        }
        "batch" => {
            for step in p["steps"].as_array_mut().into_iter().flatten() {
                if step["kind"] == "wait" {
                    hide_condition(&mut step["condition"], full);
                } else {
                    hide_action(step, full);
                }
            }
        }
        "find" if !full => {
            if let Some(s) = p.get("text").cloned() {
                p["text"] = length("text_len", &s);
            }
        }
        "shell" => {
            if let Some(s) = p.get("command").cloned()
                && super::secrets::marked(&p)
            {
                p["command"] = length("secret_len", &s);
            }
        }
        "camera" => {
            for key in ["qr", "image_b64"] {
                if let Some(s) = p.get(key).cloned() {
                    p[key] = length("text_len", &s);
                }
            }
        }
        "clipboard" => {
            if let Some(s) = p.get("set").cloned() {
                p["set"] = length("text_len", &s);
            }
        }
        "approval_ask" => {
            p = json!({"category": p["category"]});
        }
        "person" => {
            if let Some(t) = p["input"].get("text").cloned() {
                p["input"]["text"] = length("text_len", &t);
            }
        }
        "approval_answer" => {
            p = json!({"allow": p["allow"]});
        }
        "mask" => {
            if let Some(s) = p.get("text").cloned() {
                p["text"] = length("text_len", &s);
            }
        }
        m if KEPT_AS_SENT.contains(&m) || m == "find" => {}
        _ => redact(&mut p),
    }
    p
}

/// The methods whose params a trace keeps as they came: none takes text typed onto a phone or a secret. A method not
/// here and not shaped above is kept with every string redacted, so a new one never writes what it was given until it
/// is listed (decision D1161).
const KEPT_AS_SENT: &[&str] = &[
    "hello",
    "expect",
    "video",
    "why",
    "watch",
    "stop",
    "resume",
    "takeover",
    "shutdown",
    "devices",
    "farm_up",
    "farm_down",
    "farm_status",
    "device",
    "hidden",
    "boot",
    "fork",
    "fork_list",
    "fork_rm",
    "told",
    "jumps",
    "release",
    "snapshot",
    "screenshot",
    "heal",
    "apps",
    "app",
    "health",
    "setting",
    "logs",
    "network",
    "notifications",
    "page",
    "record",
    "journal",
    "build",
    "files",
    "checkpoint",
    "teach",
    "demo",
    "env",
    "mark",
    "perf",
    "memory",
    "storage",
    "drain",
    "routes",
    "profile",
    "location",
];

fn redact(v: &mut Value) {
    match v {
        Value::String(s) => *s = "[redacted]".into(),
        Value::Array(items) => items.iter_mut().for_each(redact),
        Value::Object(o) => o.values_mut().for_each(redact),
        _ => {}
    }
}

/// Removes files older than `age` under `dir`, and the folders under it that this left empty or that were empty and
/// older than `age`. A symbolic link to a folder is not followed: it may point outside phonedriver's home (a user
/// keeping evidence), and only what is really under `dir` is ours to clean.
pub fn clean_older_than(dir: &std::path::Path, age: Duration) {
    sweep(dir, age);
}

fn sweep(dir: &std::path::Path, age: Duration) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    let older = |entry: &std::fs::DirEntry| {
        entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|m| m.elapsed().ok())
            .is_some_and(|e| e > age)
    };
    let mut removed = false;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            let emptied = sweep(&path, age);
            if (emptied || older(&entry)) && std::fs::remove_dir(&path).is_ok() {
                removed = true;
            }
            removed |= emptied;
        } else if older(&entry) && std::fs::remove_file(path).is_ok() {
            removed = true;
        }
    }
    removed
}

#[cfg(all(test, unix))]
mod clean_tests {
    use super::*;

    #[test]
    fn clean_does_not_follow_a_symlink_to_a_folder() {
        let root = tempfile::tempdir().unwrap();
        let outside = root.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), "evidence").unwrap();
        let tmp = root.path().join("tmp");
        std::fs::create_dir(&tmp).unwrap();
        std::fs::write(tmp.join("old.png"), "x").unwrap();
        std::os::unix::fs::symlink(&outside, tmp.join("link")).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        clean_older_than(&tmp, Duration::from_millis(1));
        assert!(
            outside.join("keep.txt").exists(),
            "a file outside the cleaned folder was deleted"
        );
        assert!(
            !tmp.join("old.png").exists(),
            "an old file in the cleaned folder was kept"
        );
    }
}

#[cfg(test)]
mod wait_tests {
    use serde_json::json;

    use super::sanitize;

    #[test]
    fn a_camera_call_is_traced_by_the_length_of_what_it_shows_even_when_the_trace_is_full() {
        for full in [false, true] {
            let qr = sanitize("camera", &json!({"qr": "app://login/s3cretT0ken"}), full);
            assert_eq!(qr, json!({"qr": {"text_len": 23}}));
            let picture = sanitize("camera", &json!({"image_b64": "aGVsbG8="}), full);
            assert_eq!(picture, json!({"image_b64": {"text_len": 8}}));
        }
    }

    #[test]
    fn a_method_the_trace_does_not_know_keeps_no_string_it_was_given() {
        let params = json!({"device": "fake:1", "token": "hunter2-secret", "n": 3, "list": ["a", {"b": "c"}]});
        assert_eq!(
            sanitize("brand_new_method", &params, true),
            json!({"device": "[redacted]", "token": "[redacted]", "n": 3, "list": ["[redacted]", {"b": "[redacted]"}]})
        );
        let snapshot = json!({"device": "fake:1", "within": "List"});
        assert_eq!(sanitize("snapshot", &snapshot, false), snapshot);
        for method in crate::daemon::ACTOR_METHODS {
            let traced = sanitize(method, &json!({"device": "fake:1"}), true);
            assert_eq!(traced["device"], "fake:1", "{method} is redacted");
        }
    }

    #[test]
    fn a_secret_set_field_or_shell_filled_from_the_environment_is_traced_as_a_secret() {
        let set = json!({"action": {"kind": "set", "fields": [{"field": {"text": "PIN"}, "value": "4821", "secret_env": "PIN"}]}});
        let traced = sanitize("act", &set, true);
        assert_eq!(
            traced["action"]["fields"][0]["value"],
            json!({"secret_len": 4})
        );
    }

    #[test]
    fn a_malformed_condition_in_a_batch_is_traced_as_it_came() {
        let params = json!({"steps": [{"kind": "wait", "condition": "settled"}]});
        assert_eq!(sanitize("batch", &params, false), params);
    }

    #[test]
    fn a_log_wait_is_traced_by_the_length_of_its_pattern_unless_the_trace_is_full() {
        let params = json!({"condition": {"log": {"pattern": "token=|code", "app": "Example"}}});
        let short = sanitize("wait", &params, false);
        assert_eq!(
            short["condition"]["log"],
            json!({"pattern": {"pattern_len": 11}, "app": "Example"})
        );
        let full = sanitize("wait", &params, true);
        assert_eq!(full["condition"]["log"]["pattern"], "token=|code");
        let vpn = sanitize("wait", &json!({"condition": {"vpn": "up"}}), false);
        assert_eq!(vpn["condition"]["vpn"], "up");
    }
}
