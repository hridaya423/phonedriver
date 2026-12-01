//! What `demo on` changed on a device and when, one file per device in `demo-before/` under the daemon's home
//! (decision D315). A file, so that `demo off` from a daemon started later still puts it back.

use std::path::Path;

use phonedriver_core::demo::Before;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dressing {
    /// The daemon's id for the device, as `--device` names it.
    pub device: String,
    /// When `demo on` dressed the screen, in milliseconds since the Unix epoch.
    pub on_at_ms: i64,
    pub was: Vec<Before>,
}

const FOLDER: &str = "demo-before";

pub fn read(home: &Path, device: &str) -> Result<Option<Dressing>, String> {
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

/// Every record in `home`, as each file's name and what it holds, or why it cannot be read.
pub fn all(home: &Path) -> Vec<(String, Result<Dressing, String>)> {
    let Ok(entries) = std::fs::read_dir(home.join(FOLDER)) else {
        return Vec::new();
    };
    let mut out: Vec<_> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .map(|p| {
            let name = p
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let held = std::fs::read(&p)
                .map_err(|e| e.to_string())
                .and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()));
            (name, held)
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Writes the record, or with `None` removes it.
pub fn write(home: &Path, device: &str, dressing: Option<&Dressing>) -> Result<(), String> {
    let path = super::originals::file(home, FOLDER, device);
    let failed = |e: std::io::Error| format!("cannot write {}: {e}", path.display());
    let Some(dressing) = dressing else {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(failed(e)),
            _ => Ok(()),
        };
    };
    let text = serde_json::to_vec(dressing).map_err(|e| failed(e.into()))?;
    let beside = path.with_extension("json.tmp");
    path.parent()
        .map_or(Ok(()), crate::private::dir)
        .and_then(|()| crate::private::write(&beside, &text))
        .and_then(|()| std::fs::rename(&beside, &path))
        .map_err(failed)
}
