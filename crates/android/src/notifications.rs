//! The active notifications, as the agent reads them from the notification service (decision D788).

use phonedriver_core::notice::{Notice, Notices};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct Reply {
    device_ms: u64,
    posted: Vec<Posted>,
}

#[derive(Deserialize)]
struct Posted {
    key: String,
    package: String,
    title: Option<String>,
    text: Option<String>,
    big_text: Option<String>,
    posted_ms: u64,
    ongoing: bool,
    group_summary: bool,
}

/// The notifications of the agent's reply, newest first. A group's summary with no words of its own stands for the
/// notifications listed beside it and is left out.
pub fn read(reply: &Value) -> Option<Notices> {
    let reply = Reply::deserialize(reply).ok()?;
    let words = |w: Option<String>| w.map(|w| w.trim().to_string()).filter(|w| !w.is_empty());
    let mut notices: Vec<Notice> = reply
        .posted
        .into_iter()
        .filter_map(|p| {
            let title = words(p.title);
            let text = words(p.text).or_else(|| words(p.big_text));
            (!p.group_summary || title.is_some() || text.is_some()).then_some(Notice {
                key: p.key,
                package: p.package,
                title,
                text,
                posted_ms: p.posted_ms,
                ongoing: p.ongoing,
            })
        })
        .collect();
    notices.sort_by_key(|n| std::cmp::Reverse(n.posted_ms));
    Some(Notices {
        now_ms: reply.device_ms,
        notices,
        ..Notices::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn posted(key: &str, words: Value, posted_ms: u64, group_summary: bool) -> Value {
        let mut p = json!({"key": key, "package": "com.chat", "posted_ms": posted_ms, "ongoing": false,
                           "group_summary": group_summary});
        for (name, value) in words.as_object().unwrap() {
            p[name] = value.clone();
        }
        p
    }

    #[test]
    fn notifications_come_newest_first_with_the_big_text_for_a_missing_one_and_no_empty_summary() {
        let seen = read(&json!({"device_ms": 90, "posted": [
            posted("old", json!({"title": " Ada ", "text": "hi", "big_text": "hi, long"}), 1, false),
            posted("empty summary", json!({}), 5, true),
            posted("summary", json!({"title": "2 messages"}), 3, true),
            posted("new", json!({"text": "  ", "big_text": "line\nline"}), 4, false),
        ]}))
        .unwrap();
        assert_eq!(seen.now_ms, 90);
        let got: Vec<_> = seen
            .notices
            .iter()
            .map(|n| (n.key.as_str(), n.title.as_deref(), n.text.as_deref()))
            .collect();
        assert_eq!(
            got,
            [
                ("new", None, Some("line\nline")),
                ("summary", Some("2 messages"), None),
                ("old", Some("Ada"), Some("hi")),
            ]
        );
    }

    #[test]
    fn a_reply_without_the_list_is_not_an_empty_shade() {
        assert!(read(&json!({"ok": true})).is_none());
    }
}
