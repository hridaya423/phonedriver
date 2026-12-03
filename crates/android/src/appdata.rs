//! One app's data on an Android device, kept and put back as a tar file (decision D160). Reading it takes the
//! app's own uid: the shell as root (an emulator's `adb root`, or `su`), or `run-as` for a debuggable app.

use std::path::Path;

use phonedriver_core::error::Error;

use crate::adb::{Adb, ShellPacket, quoted};

type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Way {
    Root,
    Su,
    RunAs,
}

impl Way {
    /// `command` run in the app's data folder as the way's user.
    pub(crate) fn wrap(self, package: &str, command: &str) -> String {
        match self {
            Way::Root => format!("cd /data/data/{package} && {command}"),
            Way::Su => format!("su 0 sh -c 'cd /data/data/{package} && {command}'"),
            Way::RunAs => format!("run-as {package} sh -c '{command}'"),
        }
    }
}

const NOT_READABLE: &str = "is not debuggable and this device is not rooted, so its data cannot be read or replaced: a release build keeps its data private. Use an emulator image with root (a Google APIs one, not Play Store) or a debug build of the app";

pub(crate) async fn way(adb: &Adb, serial: &str, package: &str) -> Result<Way> {
    let says = |out: crate::adb::ShellOutput| out.stdout_text().trim().to_string();
    if says(adb.shell(serial, "id -u").await?) == "0" {
        return Ok(Way::Root);
    }
    if says(adb.shell(serial, "su 0 id -u").await?) == "0" {
        return Ok(Way::Su);
    }
    let probe = adb
        .shell(serial, &format!("run-as {package} id -u"))
        .await?;
    if probe.exit_code == 0 {
        return Ok(Way::RunAs);
    }
    Err(Error::Refused {
        detail: format!("{package} {NOT_READABLE}"),
    })
}

/// Writes the app's data to `dest/data.tar`; returns its size.
pub async fn save(adb: &Adb, serial: &str, package: &str, dest: &Path) -> Result<u64> {
    let way = way(adb, serial, package).await?;
    let out = adb.shell(serial, &way.wrap(package, "tar -cf - .")).await?;
    if out.exit_code != 0 {
        return Err(Error::Transport {
            detail: format!(
                "reading the data of {package} failed: {}",
                String::from_utf8_lossy(&out.stderr)
                    .lines()
                    .next()
                    .unwrap_or("no message")
            ),
        });
    }
    std::fs::write(dest.join("data.tar"), &out.stdout).map_err(|e| Error::Transport {
        detail: format!("cannot write {}: {e}", dest.display()),
    })?;
    Ok(out.stdout.len() as u64)
}

/// Replaces the app's data with `from/data.tar`.
pub async fn restore(adb: &Adb, serial: &str, package: &str, from: &Path) -> Result<()> {
    let way = way(adb, serial, package).await?;
    let tar = std::fs::read(from.join("data.tar")).map_err(|e| Error::Transport {
        detail: format!("cannot read {}: {e}", from.display()),
    })?;
    let relabel = if way == Way::RunAs {
        ""
    } else {
        "; restorecon -R ."
    };
    let command = way.wrap(package, &format!("rm -rf ./* ./.[!.]*; tar -xf -{relabel}"));
    let adb = adb.for_quiet_work();
    let said_by = quoted(&command);
    let mut stream = adb.shell_stream(serial, &command).await?;
    for chunk in tar.chunks(32 * 1024) {
        adb.device_answer(serial, &said_by, stream.write_stdin(chunk))
            .await?;
    }
    adb.device_answer(serial, &said_by, stream.close_stdin())
        .await?;
    let mut said = Vec::new();
    loop {
        match adb.device_answer(serial, &said_by, stream.next()).await? {
            Some(ShellPacket::Stderr(d)) => said.extend(d),
            Some(ShellPacket::Exit(0)) => return Ok(()),
            Some(ShellPacket::Exit(code)) => {
                return Err(Error::Transport {
                    detail: format!(
                        "putting the data of {package} back failed with exit {code}: {}",
                        String::from_utf8_lossy(&said)
                            .lines()
                            .next()
                            .unwrap_or("no message")
                    ),
                });
            }
            Some(ShellPacket::Stdout(_)) => {}
            None => {
                return Err(Error::Transport {
                    detail: format!(
                        "the device closed the shell while the data of {package} went back"
                    ),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_runs_in_the_apps_folder_as_the_user_each_way_gives() {
        assert_eq!(
            Way::Root.wrap("com.a", "tar -cf - ."),
            "cd /data/data/com.a && tar -cf - ."
        );
        assert_eq!(
            Way::Su.wrap("com.a", "tar -cf - ."),
            "su 0 sh -c 'cd /data/data/com.a && tar -cf - .'"
        );
        assert_eq!(
            Way::RunAs.wrap("com.a", "tar -cf - ."),
            "run-as com.a sh -c 'tar -cf - .'"
        );
    }
}
