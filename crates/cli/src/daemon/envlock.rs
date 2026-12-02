//! What `env` pinned on a device and what each value was, one file per device in `env-before/` under the daemon's
//! home (decision D467). A file, so that a daemon killed in the middle of a run still has what to put back.

use std::path::Path;

use phonedriver_core::env::Pin;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub device: String,
    pub on_at_ms: i64,
    pub pins: Vec<Pin>,
    /// `demo on` was run by the pin, so putting back runs `demo off`.
    pub demo: bool,
    /// A replay pinned it for its own run: whoever ends the run, or a daemon that finds it left, puts it back.
    pub scoped: bool,
    /// The daemon process that wrote it.
    pub daemon: u32,
}

const FOLDER: &str = "env-before";

pub fn read(home: &Path, device: &str) -> Result<Option<Record>, String> {
    let path = super::originals::file(home, FOLDER, device);
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|e| {
            format!(
                "{} is not a record phonedriver can read ({e}); fix or delete it",
                path.display()
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

/// Writes the record, or with `None` removes it.
pub fn write(home: &Path, device: &str, record: Option<&Record>) -> Result<(), String> {
    let path = super::originals::file(home, FOLDER, device);
    let failed = |e: std::io::Error| format!("cannot write {}: {e}", path.display());
    let Some(record) = record else {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(failed(e)),
            _ => Ok(()),
        };
    };
    let text = serde_json::to_vec(record).map_err(|e| failed(e.into()))?;
    let beside = path.with_extension("json.tmp");
    path.parent()
        .map_or(Ok(()), crate::private::dir)
        .and_then(|()| crate::private::write(&beside, &text))
        .and_then(|()| std::fs::rename(&beside, &path))
        .map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_is_a_file_per_device_and_none_removes_it() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(read(home.path(), "android:emulator-5554").unwrap(), None);
        let record = Record {
            device: "android:emulator-5554".into(),
            on_at_ms: 5,
            pins: vec![Pin {
                key: "locale".into(),
                was: None,
                set: "de-DE".into(),
            }],
            demo: false,
            scoped: true,
            daemon: 7,
        };
        write(home.path(), "android:emulator-5554", Some(&record)).unwrap();
        assert_eq!(
            read(home.path(), "android:emulator-5554").unwrap(),
            Some(record)
        );
        write(home.path(), "android:emulator-5554", None).unwrap();
        assert_eq!(read(home.path(), "android:emulator-5554").unwrap(), None);
        write(home.path(), "android:emulator-5554", None).unwrap();
    }
}
