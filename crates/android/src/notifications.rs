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
