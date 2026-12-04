//! `phonedriver bug` (decisions D502, D1125): the device's last calls as one bug report a person can hand on: the
//! device, the app and its build, the steps and what each replied, the screen now with the code lines behind its
//! elements, the requests that failed, and a steps file that replays the run. It is one page beside its steps file,
//! or Markdown, written on this machine and sent nowhere.

use std::io;
use std::path::PathBuf;

use serde_json::{Value, json};

/// What the report holds besides what `why` keeps.
pub struct Extras {
    /// The snapshot of the screen now, with source lines when the app gives them.
    pub screen: Option<String>,
    /// The failed requests, as `logs --net --failed` lists them.
    pub requests: Option<String>,
    /// The steps file's lines, to put inside the report when no file is written beside it.
    pub steps: Option<String>,
}

/// The page to write for `-o`: the file it names; inside the folder it names, which it makes, when it is a folder or
/// has no extension; and `bug-<date>-<time>.html` here without it.
pub fn page_path(output: Option<PathBuf>, now_ms: u64) -> io::Result<PathBuf> {
    let name = || PathBuf::from(crate::why::default_name(now_ms));
    Ok(match output {
        None => name(),
        Some(dir) if dir.is_dir() || dir.extension().is_none() => {
            std::fs::create_dir_all(&dir)?;
            dir.join(name())
        }
        Some(file) => file,
    })
}

/// Puts what a page holds besides `why`'s data into `d`: the screen now with its screenshot as base64 PNG, the
/// requests that failed and the steps file's lines. The picture goes in after `why::shared`, which would look for the
/// device's id inside its base64.
pub fn add_now(d: &mut Value, extra: &Extras, png: Option<&str>) {
    d["now_screen"] = json!({"snapshot": extra.screen, "png": png});
    d["requests"] = json!(extra.requests);
    d["script"] = json!(extra.steps);
}

fn fenced(title: &str, body: &str) -> String {
    format!("\n## {title}\n\n```\n{}\n```\n", body.trim_end())
}

pub fn markdown(d: &Value, extra: &Extras) -> String {
    let app = d["app"]["name"]
        .as_str()
        .or(d["app"]["id"].as_str())
        .unwrap_or("the app");
    let mut out = format!("# Bug report: {app}\n\n```\n");
    out.push_str(crate::why::report(d).trim_end());
    out.push_str("\n```\n");
    if let Some(screen) = &extra.screen {
        out.push_str(&fenced("The screen now", screen));
    }
    match extra.requests.as_deref().map(str::trim) {
        Some(r) if !r.is_empty() && !r.starts_with("no ") => {
            out.push_str(&fenced("Requests that failed", r));
        }
        Some(none) if !none.is_empty() => {
            let mut rest = none.chars();
            let first = rest.next().map(char::to_uppercase).into_iter().flatten();
            out.push_str(&format!(
                "\n## Requests that failed\n\n{}{}.\n",
                first.collect::<String>(),
                rest.as_str()
            ));
        }
        _ => out.push_str("\n## Requests that failed\n\nThey could not be read.\n"),
    }
    if let Some(steps) = &extra.steps {
        out.push_str(&format!(
            "\n## Steps file\n\nSave these lines as `steps.steps` and run `phonedriver replay steps.steps`.\n\n```json\n{}\n```\n",
            steps.trim_end()
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_goes_where_o_says_and_is_named_by_the_utc_time_of_the_last_call() {
        let now = 1_764_550_440_000;
        let named = "bug-2025-12-01-0054.html";
        assert_eq!(page_path(None, now).unwrap(), PathBuf::from(named));
        let away = tempfile::tempdir().unwrap();
        let file = away.path().join("run.html");
        assert_eq!(page_path(Some(file.clone()), now).unwrap(), file);
        let new = away.path().join("report");
        assert_eq!(page_path(Some(new.clone()), now).unwrap(), new.join(named));
        let dotted = away.path().join("build.3");
        std::fs::create_dir(&dotted).unwrap();
        assert_eq!(
            page_path(Some(dotted.clone()), now).unwrap(),
            dotted.join(named)
        );
    }

    #[test]
    fn the_report_holds_the_screen_the_failed_requests_and_the_steps_when_there_is_no_file() {
        let d = json!({"device": "android", "model": "Fake", "os": "Fake 1",
            "app": {"id": "dev.x", "name": "Shop"}, "calls": []});
        let text = markdown(
            &d,
            &Extras {
                screen: Some(
                    "app dev.x\n@e1 button \"Pay\"  ← res/layout/cart.xml:9\nsource: Android layouts, 1 of 1 elements"
                        .into(),
                ),
                requests: Some("POST /api/pay 500 in 31 ms".into()),
                steps: Some("{\"method\":\"act\"}".into()),
            },
        );
        assert!(text.starts_with("# Bug report: Shop\n"), "{text}");
        assert!(text.contains("Device: Fake, Fake 1"), "{text}");
        assert!(
            text.contains("@e1 button \"Pay\"  ← res/layout/cart.xml:9"),
            "{text}"
        );
        assert!(text.contains("POST /api/pay 500 in 31 ms"), "{text}");
        assert!(
            text.contains("```json\n{\"method\":\"act\"}\n```"),
            "{text}"
        );
        let bare = markdown(
            &d,
            &Extras {
                screen: None,
                requests: Some("no request failed in this session; requests are seen from a page in Chrome (Android), and from an app launched with `launch <app> --net` (iOS Simulator)".into()),
                steps: None,
            },
        );
        assert!(
            bare.contains("## Requests that failed\n\nNo request failed in this session; requests are seen from")
                && bare.contains("`launch <app> --net` (iOS Simulator)"),
            "{bare}"
        );
        let unread = markdown(
            &d,
            &Extras {
                screen: None,
                requests: None,
                steps: None,
            },
        );
        assert!(unread.contains("They could not be read."), "{unread}");
        assert!(!bare.contains("Steps file"), "{bare}");
    }
}
