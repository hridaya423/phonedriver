//! One app's data on a Simulator, kept and put back: the app's data container copied with `cp -c`, which is a
//! copy-on-write clone on APFS (decision D160).

use std::path::Path;

use phonedriver_core::error::Error;

use crate::simulator::Result;

fn transport(detail: String) -> Error {
    Error::Transport { detail }
}

/// Bytes in the files under `dir`.
pub fn size(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => size(&e.path()),
            Ok(t) if t.is_file() => e.metadata().map(|m| m.len()).unwrap_or(0),
            _ => 0,
        })
        .sum()
}

async fn clone_contents(from: &Path, to: &Path) -> Result<()> {
    let out = tokio::process::Command::new("cp")
        .args(["-c", "-R"])
        .arg(from.join("."))
        .arg(to)
        .output()
        .await
        .map_err(|e| transport(format!("cannot run cp: {e}")))?;
    if out.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    Err(transport(format!(
        "cp -c of {} failed: {}",
        from.display(),
        said.lines().next().unwrap_or("no message")
    )))
}

/// Copies what is in the app's data container `container` into the empty folder `dest`; returns its size.
pub async fn save(container: &Path, dest: &Path) -> Result<u64> {
    clone_contents(container, dest).await?;
    Ok(size(dest))
}

/// Replaces what is in `container` with what is in `from`. The folder itself stays, with the id the system gave it.
pub async fn restore(container: &Path, from: &Path) -> Result<()> {
    let entries = std::fs::read_dir(container).map_err(|e| {
        transport(format!(
            "cannot read the app's data folder {}: {e}",
            container.display()
        ))
    })?;
    for entry in entries.filter_map(|e| e.ok()) {
        let path = entry.path();
        let gone = if path.is_dir() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        gone.map_err(|e| transport(format!("cannot remove {}: {e}", path.display())))?;
    }
    clone_contents(from, container).await
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn data_is_saved_with_its_hidden_files_and_put_back_over_what_changed() {
        let dir = tempfile::tempdir().unwrap();
        let (container, saved) = (dir.path().join("container"), dir.path().join("saved"));
        std::fs::create_dir_all(container.join("Library/Preferences")).unwrap();
        std::fs::create_dir_all(&saved).unwrap();
        std::fs::write(container.join("Library/Preferences/app.plist"), "signed-in").unwrap();
        std::fs::write(container.join(".metadata"), "id").unwrap();
        assert_eq!(save(&container, &saved).await.unwrap(), 11);
        std::fs::write(container.join("Library/Preferences/app.plist"), "a mess").unwrap();
        std::fs::write(container.join("extra"), "new").unwrap();
        restore(&container, &saved).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(container.join("Library/Preferences/app.plist")).unwrap(),
            "signed-in"
        );
        assert!(!container.join("extra").exists());
        assert!(container.join(".metadata").exists());
    }
}
