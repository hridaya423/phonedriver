//! Copies of a Simulator: `simctl clone` of a shut-down device, booted with no window, and removed again (D159).

use std::time::{Duration, Instant};

use phonedriver_core::error::Error;
use serde_json::Value;

use crate::simulator::{Result, in_every_set, simctl};

const SHUTDOWN_WAIT: Duration = Duration::from_secs(60);

/// One line of `simctl list devices -j`, whatever its state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub udid: String,
    pub name: String,
    pub os: String,
    pub state: String,
}

impl Entry {
    pub fn booted(&self) -> bool {
        self.state == "Booted"
    }

    pub fn shut_down(&self) -> bool {
        self.state == "Shutdown"
    }
}

/// The iOS devices `simctl list devices -j` holds, in any state.
pub fn parse_all(json: &str) -> Result<Vec<Entry>> {
    let v: Value = serde_json::from_str(json).map_err(|e| Error::Transport {
        detail: format!("simctl printed a device list that does not parse: {e}"),
    })?;
    let mut out = Vec::new();
    for (runtime, devices) in v["devices"].as_object().into_iter().flatten() {
        let Some(tail) = runtime.rsplit('.').next() else {
            continue;
        };
        let Some(("iOS", version)) = tail.split_once('-') else {
            continue;
        };
        for d in devices.as_array().into_iter().flatten() {
            let (Some(udid), Some(name), Some(state)) =
                (d["udid"].as_str(), d["name"].as_str(), d["state"].as_str())
            else {
                continue;
            };
            out.push(Entry {
                udid: udid.to_string(),
                name: name.to_string(),
                os: format!("iOS {}", version.replace('-', ".")),
                state: state.to_string(),
            });
        }
    }
    Ok(out)
}

/// The devices of the default set, then those of the fork set.
pub async fn entries() -> Result<Vec<Entry>> {
    let mut all = Vec::new();
    for out in in_every_set(&["list", "devices", "-j"]).await? {
        all.extend(parse_all(&out)?);
    }
    Ok(all)
}

pub async fn entry(udid: &str) -> Result<Option<Entry>> {
    Ok(entries().await?.into_iter().find(|e| e.udid == udid))
}

/// Shuts `udid` down and returns when `simctl` lists it as shut down: a clone made before that is refused with
/// `Unable to clone device in current state: Booted`.
pub async fn shut_down(udid: &str) -> Result<()> {
    let _ = simctl(&["shutdown", udid]).await;
    let began = Instant::now();
    loop {
        match entry(udid).await? {
            Some(e) if e.shut_down() => return Ok(()),
            None => return Ok(()),
            _ if began.elapsed() > SHUTDOWN_WAIT => {
                return Err(Error::Transport {
                    detail: format!(
                        "the Simulator {udid} was still not shut down after {} s",
                        SHUTDOWN_WAIT.as_secs()
                    ),
                });
            }
            _ => tokio::time::sleep(Duration::from_millis(200)).await,
        }
    }
}

/// `simctl clone` returns before the copy's `device.plist` is written: 65 to 70 ms before, three of three clones on
/// Xcode 27 (2026-12-05). That file is how a later `simctl` call is known to need `--set`, so a `bootstatus` sent in
/// that gap went to the default set and failed with `Invalid device`, 10 of 12 forks on 2026-12-04 (D1184).
const LISTED_WAIT: Duration = Duration::from_secs(10);

/// A copy-on-write copy of the shut-down device `udid`, called `name`, in the device set `set`. Its new id, once
/// the set holds it.
pub async fn clone(udid: &str, name: &str, set: &std::path::Path) -> Result<String> {
    std::fs::create_dir_all(set).map_err(io)?;
    let new = simctl(&["clone", udid, name, &set.to_string_lossy()])
        .await?
        .trim()
        .to_string();
    written(&set.join(&new).join("device.plist"), LISTED_WAIT).await?;
    Ok(new)
}

async fn written(file: &std::path::Path, wait: Duration) -> Result<()> {
    let began = Instant::now();
    while !file.is_file() {
        if began.elapsed() > wait {
            return Err(Error::Transport {
                detail: format!(
                    "simctl clone made a Simulator but {} was not written within {} s",
                    file.display(),
                    wait.as_secs()
                ),
            });
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Ok(())
}

/// The files of a Simulator's data that name where its apps live, as absolute paths holding the device's id. `simctl
/// clone` copies them as they are, so on a copy `simctl launch` runs the source's app from the source's bundle and
/// writes the source's data container: observed on the iOS 26.5 Simulator, four forks that each tapped a button wrote
/// all four taps into one `putb.log` (the source's), and `lsof` on a fork's app showed the source's paths.
const PATH_FILES: [&str; 2] = ["var/db/lsd", "var/run/launchd_bootstrap.plist"];

/// Points the copy `new` of `source` at its own apps: in every file of `PATH_FILES` (a folder is read one level
/// deep), the source's id is replaced by the copy's. Both ids are 36 characters, so no offset in a binary store moves.
/// `devices` is the device set that holds the copy's folder.
pub fn repoint(devices: &std::path::Path, source: &str, new: &str) -> Result<usize> {
    let (from, to) = (source.as_bytes(), new.as_bytes());
    if from.len() != to.len() {
        return Err(Error::Transport {
            detail: format!("Simulator ids {source} and {new} differ in length"),
        });
    }
    let root = devices.join(new).join("data");
    let mut changed = 0;
    for part in PATH_FILES {
        let path = root.join(part);
        let files: Vec<std::path::PathBuf> = if path.is_dir() {
            std::fs::read_dir(&path)
                .map_err(io)?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.is_file())
                .collect()
        } else {
            vec![path]
        };
        for file in files {
            let Ok(bytes) = std::fs::read(&file) else {
                continue;
            };
            let swapped = replace_all(&bytes, from, to);
            if swapped != bytes {
                std::fs::write(&file, swapped).map_err(io)?;
                changed += 1;
            }
        }
    }
    Ok(changed)
}

fn io(e: std::io::Error) -> Error {
    Error::Transport {
        detail: format!("cannot rewrite a Simulator's files: {e}"),
    }
}

fn replace_all(bytes: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(from) {
            out.extend_from_slice(to);
            i += from.len();
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

/// Whether `listapps` output (`simctl listapps`) still names `source`, which is what a copy that runs the
/// source's apps looks like.
pub fn names_the_source(listapps: &str, source: &str) -> bool {
    listapps.contains(source)
}

/// Boots `udid` with no window and returns when it has booted.
pub async fn boot(udid: &str) -> Result<()> {
    simctl(&["bootstatus", udid, "-b"]).await.map(|_| ())
}

/// Shuts `udid` down and deletes it with its data.
pub async fn remove(udid: &str) -> Result<()> {
    shut_down(udid).await?;
    simctl(&["delete", udid]).await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = "C31AFE0E-C431-494E-B161-DE543A84B364";
    const NEW: &str = "B85D20B9-5F77-49EC-9F32-3DA697423D10";

    #[test]
    fn a_copy_is_pointed_at_its_own_apps_in_the_files_that_name_them_and_no_others() {
        let devices = tempfile::tempdir().unwrap();
        let data = devices.path().join(NEW).join("data");
        std::fs::create_dir_all(data.join("var/db/lsd")).unwrap();
        std::fs::create_dir_all(data.join("var/run")).unwrap();
        std::fs::create_dir_all(data.join("Library")).unwrap();
        let path = format!("/Users/me/Devices/{OLD}/data/Containers/Bundle");
        let store = [
            b"\0\x01".as_slice(),
            path.as_bytes(),
            b"\xff",
            path.as_bytes(),
        ]
        .concat();
        std::fs::write(data.join("var/db/lsd/a.csstore"), &store).unwrap();
        std::fs::write(
            data.join("var/run/launchd_bootstrap.plist"),
            path.as_bytes(),
        )
        .unwrap();
        std::fs::write(data.join("Library/log"), path.as_bytes()).unwrap();
        assert_eq!(repoint(devices.path(), OLD, NEW).unwrap(), 2);
        let after = std::fs::read(data.join("var/db/lsd/a.csstore")).unwrap();
        assert_eq!(after.len(), store.len());
        assert!(!String::from_utf8_lossy(&after).contains(OLD));
        assert_eq!(String::from_utf8_lossy(&after).matches(NEW).count(), 2);
        assert!(
            String::from_utf8_lossy(&std::fs::read(data.join("Library/log")).unwrap())
                .contains(OLD)
        );
        assert_eq!(repoint(devices.path(), OLD, NEW).unwrap(), 0);
    }

    #[tokio::test]
    async fn a_copy_is_handed_back_only_when_its_device_file_is_written() {
        let set = tempfile::tempdir().unwrap();
        let file = set.path().join(NEW).join("device.plist");
        std::fs::create_dir(set.path().join(NEW)).unwrap();
        let late = file.clone();
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(70));
            std::fs::write(late, "").unwrap();
        });
        let began = Instant::now();
        written(&file, Duration::from_secs(5)).await.unwrap();
        assert!(file.is_file());
        assert!(began.elapsed() >= Duration::from_millis(60));
        writer.join().unwrap();
    }

    #[tokio::test]
    async fn a_copy_whose_device_file_never_comes_is_an_error_that_names_the_file() {
        let set = tempfile::tempdir().unwrap();
        let file = set.path().join(NEW).join("device.plist");
        let err = written(&file, Duration::from_millis(40)).await.unwrap_err();
        assert!(err.to_string().contains("device.plist"), "{err}");
    }

    #[test]
    fn a_listing_that_still_names_the_source_is_a_copy_that_runs_the_sources_apps() {
        assert!(names_the_source(
            &format!("DataContainer = \"/D/{OLD}/data\""),
            OLD
        ));
        assert!(!names_the_source(
            &format!("DataContainer = \"/D/{NEW}/data\""),
            OLD
        ));
    }

    #[test]
    fn every_ios_device_is_read_with_its_state_and_other_systems_are_left_out() {
        let json = r#"{"devices":{
            "com.apple.CoreSimulator.SimRuntime.iOS-26-5":[
                {"udid":"A","name":"iPhone 17","state":"Shutdown","isAvailable":true},
                {"udid":"B","name":"iPhone 17 (fork 1)","state":"Booted","isAvailable":true}],
            "com.apple.CoreSimulator.SimRuntime.tvOS-26-5":[{"udid":"T","name":"Apple TV","state":"Shutdown"}]}}"#;
        let all = parse_all(json).unwrap();
        assert_eq!(
            all.iter()
                .map(|e| (e.udid.as_str(), e.os.as_str(), e.state.as_str()))
                .collect::<Vec<_>>(),
            [("A", "iOS 26.5", "Shutdown"), ("B", "iOS 26.5", "Booted")]
        );
        assert!(all[0].shut_down() && !all[0].booted());
        assert!(all[1].booted());
    }
}
