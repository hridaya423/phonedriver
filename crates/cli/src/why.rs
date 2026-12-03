//! `phonedriver bug --html` (decision D219): the daemon's last 30 seconds of a device, written as one HTML file that holds
//! everything it shows, and the steps as text to paste into an issue.

use std::path::Path;

use serde_json::Value;

const PAGE: &str = include_str!("why/page.html");
const DATA: &str = "/*WHY-DATA*/";
const SCREEN_LINES: usize = 20;

/// The methods a person repeats to reproduce what happened; the rest only looked.
fn is_step(method: &str) -> bool {
    matches!(
        method,
        "act" | "batch" | "wait" | "app" | "clipboard" | "shell" | "setting"
    )
}

fn calls(d: &Value) -> &[Value] {
    d["calls"].as_array().map_or(&[], Vec::as_slice)
}

/// The kept calls that crashed the app in front, or left it not responding.
pub fn crashes(d: &Value) -> usize {
    calls(d).iter().filter(|c| trouble(c).is_some()).count()
}

fn trouble(c: &Value) -> Option<String> {
    if let Some(what) = c["crashed"]["what"].as_str() {
        let app = c["crashed"]["app"].as_str().unwrap_or("the app");
        let did = match c["crashed"]["not_responding"] == true {
            true => "stopped answering",
            false => "crashed",
        };
        return Some(format!("{app} {did}: {what}"));
    }
    c["screen"]["alerts"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .find(|t| {
            t.contains("isn't responding")
                || t.contains("keeps stopping")
                || t.contains("has stopped")
        })
        .map(str::to_string)
}

/// Seconds from the first kept call's start to the last one's end.
pub fn span_s(d: &Value) -> u64 {
    let c = calls(d);
    let first = c.first().and_then(|c| c["t0"].as_u64()).unwrap_or(0);
    let last = c.last().and_then(|c| c["t1"].as_u64()).unwrap_or(first);
    last.saturating_sub(first).div_ceil(1000)
}

/// `y, m, d, h, mi, s` in UTC.
fn utc(ms: u64) -> (i64, u32, u32, u32, u32, u32) {
    let secs = (ms / 1000) as i64;
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400) as u32);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day, rest / 3600, rest / 60 % 60, rest % 60)
}

/// `bug-2026-11-29-1412.html`, in UTC.
pub fn default_name(now_ms: u64) -> String {
    let (y, m, d, h, mi, _) = utc(now_ms);
    format!("bug-{y:04}-{m:02}-{d:02}-{h:02}{mi:02}.html")
}

fn clock(ms: u64) -> String {
    let (_, _, _, h, mi, s) = utc(ms);
    format!("{h:02}:{mi:02}:{s:02}")
}

/// The steps as a person pastes them into an issue: the device, the app and its build, then each call that acted
/// with what it replied, then what the last screen showed.
pub fn report(d: &Value) -> String {
    let c = calls(d);
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let mut out = String::new();
    let device = [text(&d["model"]), text(&d["os"])]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    let device = if device.is_empty() {
        platform(&text(&d["device"]))
    } else {
        device
    };
    if !device.is_empty() {
        out.push_str(&format!("Device: {device}\n"));
    }
    if let Some(app) = d["app"]["id"].as_str() {
        let build = d["build"]
            .as_str()
            .map(|b| format!(", build {b}"))
            .unwrap_or_default();
        match d["app"]["name"].as_str() {
            Some(name) => out.push_str(&format!("App: {name} ({app}){build}\n")),
            None => out.push_str(&format!("App: {app}{build}\n")),
        }
    }
    if let (Some(first), Some(last)) = (c.first(), c.last()) {
        let (y, m, day, ..) = utc(first["t0"].as_u64().unwrap_or(0));
        out.push_str(&format!(
            "When: {y:04}-{m:02}-{day:02}, {} to {} UTC\n",
            clock(first["t0"].as_u64().unwrap_or(0)),
            clock(last["t1"].as_u64().unwrap_or(0))
        ));
    }
    if let (Some(n), Some(since)) = (
        d["earlier"].as_u64().filter(|n| *n > 0),
        d["since"].as_u64(),
    ) {
        out.push_str(&format!(
            "Not shown: the {n} {} on this device before step 1, from {} UTC; step 1 is not where it began.\n",
            if n == 1 { "call" } else { "calls" },
            clock(since)
        ));
    }
    out.push_str("\nSteps (phonedriver calls and what each replied):\n");
    let mut n = 0;
    for call in c
        .iter()
        .filter(|c| is_step(c["method"].as_str().unwrap_or_default()))
    {
        n += 1;
        out.push_str(&format!("{n}. {}\n", text(&call["what"])));
        let lines: Vec<String> = call["lines"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|l| !l.starts_with("hint: "))
            .map(str::to_string)
            .collect();
        for line in lines {
            out.push_str(&format!("   → {line}\n"));
        }
        for change in call["changes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            out.push_str(&format!("     {change}\n"));
        }
        if let Some(t) = trouble(call) {
            out.push_str(&format!("   ✕ {t}\n"));
        }
    }
    if n == 0 {
        out.push_str("(none: the calls kept only looked at the screen)\n");
    }
    let noted: Vec<&str> = c
        .iter()
        .filter_map(|call| call["remarks"].as_array())
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if !noted.is_empty() {
        out.push_str("\nNoted about the device:\n");
        for line in noted {
            out.push_str(&format!("  {line}\n"));
        }
    }
    if let Some(screen) = c
        .iter()
        .rev()
        .find_map(|c| c["screen"]["elements"].as_array())
    {
        out.push_str("\nThe screen at the end:\n");
        let shown: Vec<&str> = screen
            .iter()
            .filter_map(|e| e["line"].as_str())
            .filter(|l| l.contains('"'))
            .collect();
        for line in shown.iter().take(SCREEN_LINES) {
            out.push_str(&format!("  {line}\n"));
        }
        if shown.len() > SCREEN_LINES {
            out.push_str(&format!("  … {} more\n", shown.len() - SCREEN_LINES));
        }
    }
    let replay = &d["replay"];
    if let Some(file) = replay["file"].as_str() {
        let n = replay["steps"].as_u64().unwrap_or(0);
        let app = app_named(d);
        let name = std::path::Path::new(file)
            .file_name()
            .map_or(file.into(), |n| n.to_string_lossy());
        let steps = phonedriver_core::render::plural(n, "step");
        out.push_str(&format!("\nTo see it again: phonedriver replay {name}\n"));
        out.push_str(&if replay["from_launch"] == true {
            format!(
                "{name} holds every step of this run, in order, from the launch of {app} with --restart ({steps}); replaying it needs no model; run it from the folder that holds the file.\n"
            )
        } else {
            format!(
                "{name} holds every step of this run that was kept, in order ({steps}); replaying it needs no model; run it from the folder that holds the file. No launch of {app} with --restart is among them, so start where the first one started.\n"
            )
        });
        for note in replay["notes"].as_array().into_iter().flatten() {
            out.push_str(&format!("{}\n", note.as_str().unwrap_or_default()));
        }
    }
    out
}

/// `android` of `android:emulator-5554`.
fn platform(id: &str) -> String {
    id.split_once(':').map_or(id, |(p, _)| p).to_string()
}

/// `d` as a report handed to someone else may hold it (decision D292): the device by its model, its OS and its
/// platform, never its id, and each of `folders`, this computer's, by the words given with it. A serial under 4
/// characters (a test's `fake:1`) is left, as it would take digits out of every line. The video is left as it is: its
/// pictures are base64, where an id is only ever there by chance.
pub fn shared(d: &Value, folders: &[(String, &str)]) -> Value {
    let id = d["device"].as_str().unwrap_or_default().to_string();
    let serial = id
        .split_once(':')
        .map_or(id.as_str(), |(_, s)| s)
        .split('+')
        .next()
        .unwrap_or_default();
    let sep = std::path::MAIN_SEPARATOR;
    let mut masks: Vec<(String, String)> = folders
        .iter()
        .filter(|(f, _)| !f.is_empty())
        .map(|(f, words)| (format!("{f}{sep}"), format!("{words}{sep}")))
        .collect();
    if !id.is_empty() {
        masks.push((id.clone(), "<device>".into()));
    }
    if serial.len() >= 4 && serial != id {
        masks.push((serial.to_string(), "<device>".into()));
    }
    let mut d = d.clone();
    let named = d.as_object_mut().and_then(|o| o.remove("named"));
    let named = named
        .as_ref()
        .and_then(|n| Some((n[0].as_str()?, n[1].as_str()?)));
    let mut whole = folders.to_vec();
    if let Some((given, shared)) = named {
        d["model"] = Value::from(shared);
        whole.push((given.to_string(), shared));
        // A Simulator keeps its type's name until someone renames it, and a name of 3 characters is part of words.
        if given.chars().count() >= 4 && !shared.contains(given) {
            masks.push((given.to_string(), shared.to_string()));
        }
    }
    masks.sort_by_key(|(m, _)| std::cmp::Reverse(m.len()));
    let video = d["video"].take();
    d["device"] = Value::from(platform(&id));
    mask(&mut d, &masks, &whole);
    d["video"] = video;
    d
}

fn mask(v: &mut Value, masks: &[(String, String)], folders: &[(String, &str)]) {
    match v {
        Value::String(s) => {
            if let Some((_, words)) = folders.iter().find(|(f, _)| f == s) {
                *s = (*words).to_string();
            }
            for (m, words) in masks {
                if s.contains(m.as_str()) {
                    *s = s.replace(m.as_str(), words);
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|v| mask(v, masks, folders)),
        Value::Object(o) => o.values_mut().for_each(|v| mask(v, masks, folders)),
        _ => {}
    }
}

fn app_named(d: &Value) -> String {
    match (d["app"]["name"].as_str(), d["app"]["id"].as_str()) {
        (Some(name), Some(id)) => format!("{name} ({id})"),
        (None, Some(id)) => id.to_string(),
        _ => "the app".to_string(),
    }
}

/// The steps that replay this run, in the form `save` writes: from the last launch with `--restart` of the app in
/// front, or every kept step when there is none, and which of the two (decision D275).
pub fn replay_steps(d: &Value) -> (Vec<Value>, bool) {
    let steps: Vec<Value> = d["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| s["step"].clone())
        .collect();
    let app = [&d["app"]["id"], &d["app"]["name"]];
    let cold = steps.iter().rposition(|s| {
        let a = &s["params"]["action"];
        a["kind"] == "launch"
            && a["restart"] == true
            && app.iter().any(|x| x.is_string() && **x == a["app"])
    });
    match cold {
        Some(i) => (steps[i..].to_vec(), true),
        None => (steps, false),
    }
}

/// The page with `d` and its report inside it. `<` is escaped in the data, so no text from the phone can end the
/// script that holds it.
pub fn page(d: &Value) -> String {
    let mut d = d.clone();
    d["report"] = Value::from(report(&d));
    let json = d.to_string().replace('<', "\\u003c");
    PAGE.replacen(DATA, &json, 1)
}

/// Writes the page owner-only (0600 on Unix, D105) and returns its size in bytes.
pub fn write(path: &Path, d: &Value) -> std::io::Result<u64> {
    let html = page(d);
    crate::private::write(path, html.as_bytes())?;
    Ok(html.len() as u64)
}

/// `wrote bug-2026-11-29-1412.html and bug-2026-11-29-1412.steps (31 s, 9 calls, 1 crash) · 4.1 MB`
pub fn wrote(path: &Path, steps: Option<&Path>, d: &Value, bytes: u64) -> String {
    let n = calls(d).len();
    let crashes = crashes(d);
    let mut parts = vec![
        format!("{} s", span_s(d)),
        format!("{n} call{}", if n == 1 { "" } else { "s" }),
    ];
    if crashes > 0 {
        parts.push(format!(
            "{crashes} crash{}",
            if crashes == 1 { "" } else { "es" }
        ));
    }
    if d["video"].is_null() {
        parts.push("no video".into());
    }
    let size = if bytes >= 1_000_000 {
        format!("{:.1} MB", bytes as f64 / 1e6)
    } else {
        format!("{} kB", bytes.div_ceil(1000))
    };
    let steps = steps.map_or(String::new(), |s| format!(" and {}", s.display()));
    format!(
        "ok wrote {}{steps} ({}) · {size}",
        path.display(),
        parts.join(", ")
    )
}

/// Leaves in `d` only the calls from the first of its last `n` saved steps on, and counts the earlier ones with those
/// the report does not hold (decision D981). A step is saved while its call runs, so that call ends after it.
pub fn keep_last(d: &mut Value, n: usize) {
    let from = d["steps"]
        .as_array()
        .and_then(|steps| steps.get(steps.len().saturating_sub(n)))
        .and_then(|step| step["t"].as_u64());
    let Some(from) = from else { return };
    let Some(calls) = d["calls"].as_array_mut() else {
        return;
    };
    let all = calls.len();
    calls.retain(|call| call["t1"].as_u64().is_none_or(|ended| ended >= from));
    let dropped = (all - calls.len()) as u64;
    d["earlier"] = Value::from(d["earlier"].as_u64().unwrap_or(0) + dropped);
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn kept() -> Value {
        json!({
            "device": "android:emulator-5554", "model": "sdk_gphone64_x86_64", "os": "Android API 37",
            "app": {"id": "dev.phonedriver.testbed", "name": "phonedriver testbed"}, "build": "1.0 (1)",
            "now": 1_764_425_554_000u64,
            "calls": [
                {"n": 1, "method": "snapshot", "what": "snapshot", "ok": true, "lines": ["snapshot"], "t0": 1_764_425_523_000u64, "t1": 1_764_425_523_400u64},
                {"n": 2, "method": "act", "what": "tap \"Create account\"", "ok": true,
                 "lines": ["tapped @e6 \"Create account\" · no change after 500ms"], "at": {"x": 180, "y": 400},
                 "changes": ["~ @e5 checkbox \"I accept\" off → on"],
                 "t0": 1_764_425_530_000u64, "t1": 1_764_425_530_700u64,
                 "screen": {"w": 411.4, "h": 923.4, "elements": [{"ref": "e1", "b": [0, 0, 10, 10], "line": "@e1 text \"</script><script>alert(1)</script>\""}]}},
                {"n": 3, "method": "act", "what": "tap \"Boom\"", "ok": true, "lines": ["tapped @e7 \"Boom\""],
                 "crashed": {"app": "dev.phonedriver.testbed", "what": "java.lang.IllegalStateException: planted at Buggy.boom"},
                 "t0": 1_764_425_540_000u64, "t1": 1_764_425_553_200u64}
            ],
            "frames": [], "video": null
        })
    }

    #[test]
    fn the_report_numbers_the_steps_in_the_clis_words_with_the_device_app_and_build() {
        let text = report(&kept());
        assert!(text.starts_with("Device: sdk_gphone64_x86_64, Android API 37\nApp: phonedriver testbed (dev.phonedriver.testbed), build 1.0 (1)\nWhen: 2025-11-29, 14:12:03 to 14:12:33 UTC\n"), "{text}");
        assert!(text.contains("1. tap \"Create account\"\n   → tapped @e6 \"Create account\" · no change after 500ms\n     ~ @e5 checkbox \"I accept\" off → on\n2. tap \"Boom\""), "{text}");
        assert!(text.contains("   ✕ dev.phonedriver.testbed crashed: java.lang.IllegalStateException: planted at Buggy.boom"), "{text}");
        assert!(!text.contains("1. snapshot"), "{text}");
    }

    #[test]
    fn the_report_says_how_many_calls_before_step_1_it_does_not_hold() {
        let mut d = kept();
        d["earlier"] = json!(12);
        d["since"] = json!(1_764_425_400_000u64);
        assert!(report(&d).contains("When: 2025-11-29, 14:12:03 to 14:12:33 UTC\nNot shown: the 12 calls on this device before step 1, from 14:10:00 UTC; step 1 is not where it began.\n\nSteps"), "{}", report(&d));
        d["earlier"] = json!(0);
        assert!(!report(&d).contains("Not shown"));
    }

    #[test]
    fn a_report_of_the_last_steps_lists_only_the_calls_from_the_first_of_them() {
        let mut d = kept();
        d["earlier"] = json!(0);
        d["since"] = json!(1_764_425_523_000u64);
        d["steps"] = json!([
            {"t": 1_764_425_530_500u64, "step": {"method": "act"}},
            {"t": 1_764_425_552_000u64, "step": {"method": "act"}},
        ]);
        let mut both = d.clone();
        keep_last(&mut both, 2);
        let text = report(&both);
        assert!(
            text.contains("1. tap \"Create account\"") && text.contains("2. tap \"Boom\""),
            "{text}"
        );
        keep_last(&mut d, 1);
        let text = report(&d);
        assert!(
            text.contains("Steps (phonedriver calls and what each replied):\n1. tap \"Boom\""),
            "{text}"
        );
        assert!(!text.contains("Create account"), "{text}");
        assert!(
            text.contains("Not shown: the 2 calls on this device before step 1, from 14:12:03 UTC"),
            "{text}"
        );
    }

    #[test]
    fn the_page_holds_its_data_under_a_strict_policy_and_names_no_outside_url() {
        let html = page(&kept());
        assert!(html.contains("<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; base-uri 'none'; form-action 'none'\">"));
        for scheme in ["http:", "https:", "//cdn", "@import", "url("] {
            assert!(!html.contains(scheme), "the page names {scheme}");
        }
        assert!(!html.contains(DATA));
        assert!(
            !html.contains("</script><script>alert"),
            "text from the phone ended the data's script"
        );
        assert_eq!(html.matches("</script>").count(), 2);
    }

    #[test]
    fn the_summary_line_counts_seconds_calls_and_crashes() {
        let d = kept();
        assert_eq!(
            wrote(Path::new("bug-2025-11-29-1412.html"), None, &d, 4_100_000),
            "ok wrote bug-2025-11-29-1412.html (31 s, 3 calls, 1 crash, no video) · 4.1 MB"
        );
        assert_eq!(default_name(1_764_425_554_000), "bug-2025-11-29-1412.html");
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("why.html");
        write(&path, &kept()).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}
