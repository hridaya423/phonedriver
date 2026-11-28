//! Saved moments of a device: `<home>/checkpoints/<device>/<name>/` holds `meta.json` and the saved bytes in `data/`
//! (decision D160).

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use phonedriver_core::error::Error;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Meta {
    pub name: String,
    /// What was saved: `app` for one app's data, `device` for a device's whole state.
    pub kind: String,
    pub app: Option<String>,
    pub app_name: Option<String>,
    pub at_ms: u64,
    pub bytes: u64,
}

fn key(device: &str) -> String {
    device
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn folder(home: &Path, device: &str) -> PathBuf {
    home.join("checkpoints").join(key(device))
}

pub fn path(home: &Path, device: &str, name: &str) -> PathBuf {
    folder(home, device).join(name)
}

/// Where a device writes what it saves, and reads it back from.
pub fn data(home: &Path, device: &str, name: &str) -> PathBuf {
    path(home, device, name).join("data")
}

/// What the device keeps a whole-device checkpoint as: its own names are the person's, so ours start with `pd-`.
pub fn snapshot_name(name: &str) -> String {
    format!("pd-{name}")
}

pub fn staging(home: &Path, device: &str, name: &str) -> PathBuf {
    folder(home, device).join(format!(".{name}.new"))
}

/// A name is a file name: letters, digits, `-`, `_` and `.`, up to 64, not `list` or `rm`.
pub fn valid(name: &str) -> Result<(), Error> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !ok || matches!(name, "list" | "rm") {
        return Err(Error::Refused {
            detail: format!(
                "\"{name}\" cannot name a checkpoint: use up to 64 letters, digits, `-`, `_` or `.`, and not `list` or `rm`"
            ),
        });
    }
    Ok(())
}

pub fn read(home: &Path, device: &str, name: &str) -> Option<Meta> {
    serde_json::from_slice(&std::fs::read(path(home, device, name).join("meta.json")).ok()?).ok()
}

/// The device's checkpoints, newest first.
pub fn list(home: &Path, device: &str) -> Vec<Meta> {
    let mut all: Vec<Meta> = std::fs::read_dir(folder(home, device))
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .filter_map(|e| read(home, device, e.file_name().to_str()?))
        .collect();
    all.sort_by_key(|m| std::cmp::Reverse(m.at_ms));
    all
}

pub fn remove(home: &Path, device: &str, name: &str) -> bool {
    std::fs::remove_dir_all(path(home, device, name)).is_ok()
}

/// Puts the staged folder in place under `meta.name`, replacing a checkpoint of that name.
pub fn commit(home: &Path, device: &str, meta: &Meta) -> Result<(), Error> {
    let staged = staging(home, device, &meta.name);
    let write = || -> std::io::Result<()> {
        std::fs::write(
            staged.join("meta.json"),
            serde_json::to_vec_pretty(meta).map_err(std::io::Error::other)?,
        )?;
        let place = path(home, device, &meta.name);
        let _ = std::fs::remove_dir_all(&place);
        std::fs::rename(&staged, &place)
    };
    write().map_err(|e| Error::Transport {
        detail: format!("cannot keep the checkpoint {}: {e}", meta.name),
    })
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn age(at_ms: u64) -> String {
    let secs = now_ms().saturating_sub(at_ms) / 1000;
    let (n, unit) = match secs {
        0..=59 => return "just now".into(),
        60..=3599 => (secs / 60, "minute"),
        3600..=86399 => (secs / 3600, "hour"),
        _ => (secs / 86400, "day"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

pub fn size(bytes: u64) -> String {
    match bytes {
        0..=1023 => format!("{bytes} B"),
        1024..=1_048_575 => format!("{} KB", bytes / 1024),
        _ => format!("{} MB", bytes / 1_048_576),
    }
}

pub fn seconds(took: Duration) -> String {
    format!("{:.1} s", took.as_secs_f64())
}

impl super::Daemon {
    /// Whether `rm` names a checkpoint that holds the device's own saved state, which the device deletes.
    pub(super) fn keeps_device_state(
        &self,
        device: &str,
        p: &crate::wire::CheckpointParams,
    ) -> bool {
        p.action == "rm"
            && p.name
                .as_deref()
                .and_then(|name| read(&self.home, device, name))
                .is_some_and(|m| m.kind == "device")
    }

    /// `list` and `rm` read and remove files; they need no connection to the device and take no lease.
    pub(super) fn checkpoints_of(
        &self,
        device: &str,
        p: &crate::wire::CheckpointParams,
    ) -> Result<serde_json::Value, Error> {
        if p.action == "list" {
            let saved: Vec<serde_json::Value> = list(&self.home, device)
                .into_iter()
                .map(|m| {
                    serde_json::json!({
                        "name": m.name, "kind": m.kind,
                        "app": m.app_name.or(m.app).unwrap_or_else(|| "the whole device".into()),
                        "saved": age(m.at_ms), "bytes": m.bytes, "size": size(m.bytes),
                    })
                })
                .collect();
            return Ok(serde_json::json!({"checkpoints": saved}));
        }
        let name = p.name.as_deref().ok_or_else(|| Error::Refused {
            detail: "checkpoint rm needs a name".into(),
        })?;
        valid(name)?;
        if !remove(&self.home, device, name) {
            return Err(Error::Refused {
                detail: format!("no checkpoint named \"{name}\" on {device}"),
            });
        }
        Ok(serde_json::json!({"ok": true, "summary": format!("removed the checkpoint \"{name}\"")}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_a_file_name_and_not_a_verb() {
        for ok in ["signed-in", "a.b_c-1", "x"] {
            assert!(valid(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "a/b",
            "..",
            ".hidden",
            "list",
            "rm",
            "a b",
            &"x".repeat(65),
        ] {
            assert!(valid(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_checkpoint_is_kept_under_its_device_replaced_by_name_and_listed_newest_first() {
        let home = tempfile::tempdir().unwrap();
        for (name, at) in [("a", 1), ("b", 3), ("a", 2)] {
            std::fs::create_dir_all(staging(home.path(), "sim:U", name).join("data")).unwrap();
            let meta = Meta {
                name: name.into(),
                kind: "app".into(),
                app: None,
                app_name: None,
                at_ms: at,
                bytes: 5,
            };
            commit(home.path(), "sim:U", &meta).unwrap();
        }
        let names: Vec<_> = list(home.path(), "sim:U")
            .into_iter()
            .map(|m| (m.name, m.at_ms))
            .collect();
        assert_eq!(names, [("b".to_string(), 3), ("a".to_string(), 2)]);
        assert!(list(home.path(), "sim:V").is_empty());
        assert!(remove(home.path(), "sim:U", "a"));
        assert!(read(home.path(), "sim:U", "a").is_none());
    }

    #[test]
    fn age_and_size_read_the_way_a_person_says_them() {
        assert_eq!(age(now_ms()), "just now");
        assert_eq!(age(now_ms() - 12 * 60_000), "12 minutes ago");
        assert_eq!(age(now_ms() - 3_600_000), "1 hour ago");
        assert_eq!(size(18 * 1_048_576 + 5), "18 MB");
        assert_eq!(size(300), "300 B");
        assert_eq!(size(4096), "4 KB");
    }
}
