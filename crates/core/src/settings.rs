//! System settings a device offers as typed reads and writes, and the search over them (decision D57).

use std::sync::Arc;

/// One setting. `key` is what a read or a write names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingItem {
    pub key: String,
    pub purpose: String,
    /// What a write accepts, in the device's words: `true | false`, `INTEGER(min=0, max=100)`.
    pub values: String,
    pub writable: bool,
    /// The device says a person must confirm a change to this setting.
    pub confirm: bool,
    /// Index into `SettingsIndex::screens`.
    pub screen: usize,
}

/// One screen of the settings app. `link` opens it; a screen that needs an item (one app, one SIM) has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingScreen {
    pub key: String,
    pub about: String,
    pub link: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingsIndex {
    pub items: Vec<SettingItem>,
    pub screens: Vec<SettingScreen>,
}

/// What `Device::setting` is asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingOp {
    Index,
    Get(String),
    Set { key: String, value: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingReply {
    Index(Arc<SettingsIndex>),
    /// The value now, and the device's note on it (why it cannot be read, its unit).
    Value {
        value: String,
        hint: Option<String>,
    },
}

/// The lines `find` prints, and how many more matched.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    pub lines: Vec<String>,
    pub more: usize,
}

const PURPOSE_CHARS: usize = 110;

fn cut(text: &str, chars: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= chars {
        return text.to_string();
    }
    let head: String = text.chars().take(chars).collect();
    format!("{}…", head.trim_end())
}

fn first_sentence(text: &str) -> &str {
    text.split_once(". ").map_or(text, |(head, _)| head)
}

fn title(about: &str) -> &str {
    first_sentence(about).trim().trim_end_matches('.')
}

fn fold(text: &str) -> String {
    text.split_whitespace()
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

const TITLE_CHARS: usize = 60;

impl SettingScreen {
    /// The first sentence of what the screen is about, which is the title it shows when it has one.
    pub fn title(&self) -> String {
        cut(title(&self.about), TITLE_CHARS)
    }
}

impl SettingsIndex {
    pub fn item(&self, key: &str) -> Option<&SettingItem> {
        self.items.iter().find(|i| i.key == key)
    }

    pub fn screen(&self, key: &str) -> Option<&SettingScreen> {
        self.screens.iter().find(|s| s.key == key)
    }

    /// The screen `name` means: the screen with that key, the screen a setting's key (`<screen>/<setting>`) sits on,
    /// or the one screen whose title is `name` (case and spacing ignored). A title two screens share names neither.
    pub fn named(&self, name: &str) -> Option<&SettingScreen> {
        if let Some(screen) = self.screen(name) {
            return Some(screen);
        }
        if let Some(item) = self.item(name) {
            return self.screens.get(item.screen);
        }
        if let Some(screen) = name.split_once('/').and_then(|(key, _)| self.screen(key)) {
            return Some(screen);
        }
        let wanted = fold(name);
        if wanted.is_empty() {
            return None;
        }
        let mut titled = self
            .screens
            .iter()
            .filter(|s| fold(title(&s.about)) == wanted);
        match (titled.next(), titled.next()) {
            (Some(one), None) => Some(one),
            _ => None,
        }
    }

    /// At most `limit` screens that can be opened and hold every word of `name` in their key or in what they are
    /// about (case ignored; `-`, `_` and `/` part words as spaces do), a screen whose title is `name` first.
    pub fn near(&self, name: &str, limit: usize) -> Vec<&SettingScreen> {
        let spaced = name.replace(['-', '_', '/'], " ");
        let wanted = fold(&spaced);
        if wanted.is_empty() {
            return Vec::new();
        }
        let mut near: Vec<&SettingScreen> = self
            .screens
            .iter()
            .filter(|s| s.link.is_some())
            .filter(|s| {
                let text = format!("{} {}", s.key, s.about).to_lowercase();
                wanted.split(' ').all(|w| text.contains(w))
            })
            .collect();
        near.sort_by_key(|s| fold(title(&s.about)) != wanted);
        near.truncate(limit);
        near
    }

    /// At most `limit` settings, then `screen_limit` screens, that hold every word of `query` (case ignored). A word in a setting's purpose
    /// counts for more than one in its key, and that for more than one in its screen's description.
    pub fn find(&self, query: &str, limit: usize, screen_limit: usize) -> Found {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        if words.is_empty() {
            return Found::default();
        }
        let mut hits: Vec<(usize, &SettingItem)> = self
            .items
            .iter()
            .filter_map(|item| {
                let said = item.purpose.to_lowercase();
                let key = item.key.to_lowercase();
                let around = self
                    .screens
                    .get(item.screen)
                    .map(|s| s.about.to_lowercase())
                    .unwrap_or_default();
                let mut score = 0;
                for w in &words {
                    score += match w.as_str() {
                        w if said.contains(w) => 3,
                        w if key.contains(w) => 2,
                        w if around.contains(w) => 1,
                        _ => return None,
                    };
                }
                Some((score, item))
            })
            .collect();
        hits.sort_by_key(|hit| std::cmp::Reverse(hit.0));
        let screens: Vec<&SettingScreen> = self
            .screens
            .iter()
            .filter(|s| s.link.is_some())
            .filter(|s| {
                let text = format!("{} {}", s.key, s.about).to_lowercase();
                words.iter().all(|w| text.contains(w.as_str()))
            })
            .collect();
        let mut lines: Vec<String> = hits
            .iter()
            .take(limit)
            .map(|(_, item)| {
                let values = if !item.writable {
                    "read-only".to_string()
                } else if item.confirm {
                    format!("{}, the user confirms", item.values)
                } else {
                    item.values.clone()
                };
                format!(
                    "{}  [{}]  {}",
                    item.key,
                    values,
                    cut(&item.purpose, PURPOSE_CHARS)
                )
            })
            .collect();
        lines.extend(screens.iter().take(screen_limit).map(|s| {
            format!(
                "screen {}  {}",
                s.key,
                cut(first_sentence(&s.about), PURPOSE_CHARS)
            )
        }));
        Found {
            lines,
            more: hits.len().saturating_sub(limit) + screens.len().saturating_sub(screen_limit),
        }
    }
}
