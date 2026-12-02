//! The notifications a Simulator holds, read from the files its notification service keeps under the Simulator's data
//! folder on this Mac (decision D731). Nothing is sent to the Simulator.

use std::collections::HashMap;
use std::path::Path;

use phonedriver_core::notice::Notice;
use plist::{Dictionary, Value};

/// Seconds from 1970 to 2001, where an archived date counts from.
const APPLE_EPOCH_S: f64 = 978_307_200.0;

/// Every notification delivered and not yet cleared, newest first. A Simulator that was never sent one has none.
pub fn read(data: &Path) -> Result<Vec<Notice>, String> {
    let root = data.join("Library").join("UserNotifications");
    let library = root.join("Library.plist");
    if !library.exists() {
        return Ok(Vec::new());
    }
    let mut notices = Vec::new();
    let apps = Archive::open(&library)?;
    for (app, folder) in apps.pairs(apps.root()?) {
        let Some(folder) = folder.as_string() else {
            continue;
        };
        let file = root.join(folder).join("DeliveredNotifications.plist");
        if !file.exists() {
            continue;
        }
        let delivered = Archive::open(&file)?;
        for entry in delivered.items(delivered.root()?) {
            notices.push(delivered.notice(app, entry));
        }
    }
    notices.sort_by(|a, b| {
        b.posted_ms
            .cmp(&a.posted_ms)
            .then_with(|| a.key.cmp(&b.key))
    });
    Ok(notices)
}

/// An `NSKeyedArchiver` file: a table of objects that name each other by index.
struct Archive(Dictionary);

impl Archive {
    fn open(file: &Path) -> Result<Archive, String> {
        match Value::from_file(file) {
            Ok(Value::Dictionary(d)) => Ok(Archive(d)),
            Ok(_) => Err(format!("{} is not an archive", file.display())),
            Err(e) => Err(format!("cannot read {}: {e}", file.display())),
        }
    }

    fn follow<'a>(&'a self, value: &'a Value) -> Option<&'a Value> {
        match value {
            Value::Uid(at) => self.0.get("$objects")?.as_array()?.get(at.get() as usize),
            other => Some(other),
        }
    }

    fn root(&self) -> Result<&Value, String> {
        self.0
            .get("$top")
            .and_then(|top| top.as_dictionary()?.get("root"))
            .and_then(|root| self.follow(root))
            .ok_or_else(|| "an archive of the Simulator's notifications has no root".to_string())
    }

    fn items<'a>(&'a self, value: &'a Value) -> impl Iterator<Item = &'a Value> {
        value
            .as_dictionary()
            .and_then(|d| d.get("NS.objects")?.as_array())
            .into_iter()
            .flatten()
            .filter_map(|v| self.follow(v))
    }

    /// The entries of an archived dictionary whose keys are strings.
    fn pairs<'a>(&'a self, value: &'a Value) -> impl Iterator<Item = (&'a str, &'a Value)> {
        let keys = value
            .as_dictionary()
            .and_then(|d| d.get("NS.keys")?.as_array())
            .into_iter()
            .flatten();
        keys.zip(
            value
                .as_dictionary()
                .and_then(|d| d.get("NS.objects")?.as_array())
                .into_iter()
                .flatten(),
        )
        .filter_map(|(k, v)| Some((self.follow(k)?.as_string()?, self.follow(v)?)))
    }

    fn notice(&self, app: &str, entry: &Value) -> Notice {
        let fields: HashMap<&str, &Value> = self.pairs(entry).collect();
        let text = |key: &str| {
            fields
                .get(key)
                .and_then(|v| v.as_string())
                .map(str::trim)
                .filter(|t| !t.is_empty())
        };
        let body: Vec<&str> = ["AppNotificationSubtitle", "AppNotificationMessage"]
            .into_iter()
            .filter_map(text)
            .collect();
        let posted_ms = fields
            .get("AppNotificationCreationDate")
            .and_then(|date| date.as_dictionary()?.get("NS.time")?.as_real())
            .map_or(0, |s| ((s + APPLE_EPOCH_S) * 1000.0) as u64);
        Notice {
            key: format!(
                "{app}|{}",
                text("AppNotificationIdentifier").unwrap_or_default()
            ),
            package: app.to_string(),
            title: text("AppNotificationTitle").map(str::to_string),
            text: (!body.is_empty()).then(|| body.join("\n")),
            posted_ms,
            ongoing: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plist::{Dictionary, Value};

    /// Two pushes to one app on the iOS 26.5 Simulator, as its file held them: one with a title, a subtitle and a body
    /// of two lines, then one that is a body alone. A silent push between them left nothing.
    const DELIVERED: &[u8] =
        include_bytes!("../tests/fixtures/sim_delivered_notifications_26_5.plist");

    /// `Library.plist` as the service writes it: an archived dictionary of app id to the folder of its files.
    fn library(apps: &[(&str, &str)]) -> Value {
        let mut objects = vec![Value::String("$null".into()), Value::Boolean(false)];
        let mut keys = Vec::new();
        let mut values = Vec::new();
        for (app, folder) in apps {
            for (list, text) in [(&mut keys, app), (&mut values, folder)] {
                list.push(Value::Uid(plist::Uid::new(objects.len() as u64)));
                objects.push(Value::String((*text).into()));
            }
        }
        let mut root = Dictionary::new();
        root.insert("NS.keys".into(), Value::Array(keys));
        root.insert("NS.objects".into(), Value::Array(values));
        objects[1] = Value::Dictionary(root);
        let mut top = Dictionary::new();
        top.insert("root".into(), Value::Uid(plist::Uid::new(1)));
        let mut archive = Dictionary::new();
        archive.insert("$archiver".into(), Value::String("NSKeyedArchiver".into()));
        archive.insert("$objects".into(), Value::Array(objects));
        archive.insert("$top".into(), Value::Dictionary(top));
        Value::Dictionary(archive)
    }

    fn simulator(apps: &[(&str, &str)], delivered_in: &[&str]) -> tempfile::TempDir {
        let data = tempfile::tempdir().unwrap();
        let root = data.path().join("Library").join("UserNotifications");
        std::fs::create_dir_all(&root).unwrap();
        library(apps)
            .to_file_binary(root.join("Library.plist"))
            .unwrap();
        for folder in delivered_in {
            std::fs::create_dir_all(root.join(folder)).unwrap();
            std::fs::write(
                root.join(folder).join("DeliveredNotifications.plist"),
                DELIVERED,
            )
            .unwrap();
        }
        data
    }

    #[test]
    fn a_pushed_notification_is_read_with_its_app_title_subtitle_body_and_time() {
        let data = simulator(&[("com.apple.Maps", "AAAA")], &["AAAA"]);
        let seen = read(data.path()).unwrap();
        assert_eq!(seen.len(), 2, "{seen:?}");
        let (body_only, full) = (&seen[0], &seen[1]);
        assert!(body_only.posted_ms > full.posted_ms, "newest first");
        assert_eq!(body_only.package, "com.apple.Maps");
        assert_eq!(body_only.title, None);
        assert_eq!(body_only.text.as_deref(), Some("Only a body"));
        assert_eq!(full.title.as_deref(), Some("Order shipped"));
        assert_eq!(
            full.text.as_deref(),
            Some("Pad thai\nline one\nline two \"q\" & $(x) ü")
        );
        assert_eq!(full.posted_ms, 1_796_245_014_173);
        assert_eq!(body_only.posted_ms, 1_796_245_014_266);
        assert_ne!(body_only.key, full.key);
        assert!(full.key.contains("com.apple.Maps"), "{}", full.key);
        assert!(!full.ongoing);
    }

    #[test]
    fn each_apps_file_is_read_and_an_app_with_none_adds_nothing() {
        let data = simulator(
            &[
                ("com.apple.Maps", "AAAA"),
                ("com.example.quiet", "BBBB"),
                ("com.example.two", "CCCC"),
            ],
            &["AAAA", "CCCC"],
        );
        let seen = read(data.path()).unwrap();
        let apps: std::collections::BTreeSet<_> = seen.iter().map(|n| n.package.as_str()).collect();
        assert_eq!(seen.len(), 4);
        assert_eq!(
            apps.into_iter().collect::<Vec<_>>(),
            ["com.apple.Maps", "com.example.two"]
        );
    }

    #[test]
    fn a_simulator_never_sent_a_notification_has_none_and_a_broken_file_is_said() {
        let data = tempfile::tempdir().unwrap();
        assert_eq!(read(data.path()).unwrap(), Vec::new());
        let data = simulator(&[("com.apple.Maps", "AAAA")], &["AAAA"]);
        let file = data
            .path()
            .join("Library/UserNotifications/AAAA/DeliveredNotifications.plist");
        std::fs::write(&file, b"not a property list").unwrap();
        let why = read(data.path()).unwrap_err();
        assert!(why.contains("DeliveredNotifications.plist"), "{why}");
    }
}
