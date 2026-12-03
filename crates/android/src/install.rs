//! `pm install` over adb, and what became of it when the connection dropped while it ran.

use std::collections::BTreeMap;
use std::time::Duration;

use phonedriver_core::device::{AppId, Installed, Result};
use phonedriver_core::error::{Error, INSTALL_DROPPED, INSTALL_NOT_BEGUN};
use tokio::time::Instant;

use crate::adb::{Adb, ShellOutput};

const REMOTE: &str = "/data/local/tmp/phonedriver-install.apk";
/// How long a device that dropped during an install is waited for.
const BACK_WITHIN: Duration = Duration::from_secs(30);
/// How long after it answers an install that was running may take to show.
const SHOWS_WITHIN: Duration = Duration::from_secs(10);
const ASK_EVERY: Duration = Duration::from_millis(500);

/// Installs `apk`, replacing an installed app. `pm install` goes on after the connection that asked for it is gone
/// (observed on API 37: reset 50 ms in, the app was replaced), so a stream that ends without an answer is settled by
/// what the package list shows once the device is back.
pub async fn install(adb: &Adb, serial: &str, apk: &[u8]) -> Result<Installed> {
    let begun = async {
        let before = packages(adb, serial).await?;
        adb.push(serial, apk, REMOTE, 0o644).await?;
        Ok::<_, Error>(before)
    };
    let before = begun.await.map_err(|e| Error::Refused {
        detail: format!("{INSTALL_NOT_BEGUN}: {e}"),
    })?;
    let ran = adb
        .for_quiet_work()
        .shell(serial, &format!("pm install -r {REMOTE}"))
        .await;
    let cause = match &ran {
        Ok(out) if succeeded(out) => match packages(adb, serial).await {
            Ok(after) => {
                remove(adb, serial).await;
                return Ok(Installed {
                    new: new(&before, &changed(&before, &after)),
                    cut: None,
                });
            }
            Err(e) => e.to_string(),
        },
        Ok(out) => match reason(out) {
            Some(reason) => {
                remove(adb, serial).await;
                return Err(Error::Refused {
                    detail: format!(
                        "the device refused the install, so nothing was installed: {reason}"
                    ),
                });
            }
            None => format!(
                "`pm install` exited with {} and said nothing",
                out.exit_code
            ),
        },
        Err(e) => e.to_string(),
    };
    look_for_it(adb, serial, &before, &cause).await
}

async fn look_for_it(
    adb: &Adb,
    serial: &str,
    before: &BTreeMap<String, String>,
    cause: &str,
) -> Result<Installed> {
    let asked = Instant::now();
    let mut answered: Option<Instant> = None;
    loop {
        tokio::time::sleep(ASK_EVERY).await;
        match packages(adb, serial).await {
            Ok(after) => {
                let changed = changed(before, &after);
                if !changed.is_empty() {
                    remove(adb, serial).await;
                    return Ok(Installed {
                        new: new(before, &changed),
                        cut: Some(changed),
                    });
                }
                if answered.get_or_insert_with(Instant::now).elapsed() >= SHOWS_WITHIN {
                    remove(adb, serial).await;
                    return Err(Error::Refused {
                        detail: format!(
                            "{INSTALL_DROPPED} ({cause}), and no package had been installed or replaced {} s after the device answered again",
                            SHOWS_WITHIN.as_secs()
                        ),
                    });
                }
            }
            Err(_) if answered.is_none() && asked.elapsed() < BACK_WITHIN => {}
            Err(_) if answered.is_some() && asked.elapsed() < BACK_WITHIN + SHOWS_WITHIN => {}
            Err(_) => {
                return Err(Error::Refused {
                    detail: format!(
                        "{INSTALL_DROPPED} ({cause}), and the device has not answered for {} s: whether it installed is not known",
                        BACK_WITHIN.as_secs()
                    ),
                });
            }
        }
    }
}

/// Each package and the path of its apk, which Android renames on every install.
async fn packages(adb: &Adb, serial: &str) -> Result<BTreeMap<String, String>> {
    listed(&adb.shell(serial, "pm list packages -f").await?)
}

fn listed(out: &ShellOutput) -> Result<BTreeMap<String, String>> {
    let listed: BTreeMap<String, String> = out
        .stdout_text()
        .lines()
        .filter_map(|l| l.trim().strip_prefix("package:")?.rsplit_once('='))
        .map(|(path, app)| (app.to_string(), path.to_string()))
        .collect();
    if out.exit_code != 0 || listed.is_empty() {
        return Err(Error::Transport {
            detail: format!(
                "`pm list packages -f` exited with {} and listed {} packages",
                out.exit_code,
                listed.len()
            ),
        });
    }
    Ok(listed)
}

fn changed(before: &BTreeMap<String, String>, after: &BTreeMap<String, String>) -> Vec<AppId> {
    after
        .iter()
        .filter(|(app, path)| before.get(*app) != Some(path))
        .map(|(app, _)| AppId(app.clone()))
        .collect()
}

fn new(before: &BTreeMap<String, String>, changed: &[AppId]) -> Vec<AppId> {
    changed
        .iter()
        .filter(|a| !before.contains_key(&a.0))
        .cloned()
        .collect()
}

fn succeeded(out: &ShellOutput) -> bool {
    out.stdout_text()
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .is_some_and(|l| l.trim() == "Success")
}

/// Why `pm` refused: its `Failure [...]` line, or the exception it printed to stderr (a file it cannot parse).
fn reason(out: &ShellOutput) -> Option<String> {
    let stdout = out.stdout_text();
    if let Some(failure) = stdout.lines().find(|l| l.trim().starts_with("Failure [")) {
        return Some(failure.trim().to_string());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let thrown = stderr
        .lines()
        .find(|l| l.contains("Error: ") || l.contains("Exception: "))?;
    Some(
        thrown
            .split_once("Error: ")
            .map_or(thrown, |(_, said)| said)
            .trim()
            .to_string(),
    )
}

async fn remove(adb: &Adb, serial: &str) {
    let _ = adb.shell(serial, &format!("rm {REMOTE}")).await;
}

#[cfg(test)]
mod tests {
    use super::listed;
    use crate::adb::ShellOutput;

    fn output(stdout: &str, exit_code: i32) -> ShellOutput {
        ShellOutput {
            stdout: stdout.as_bytes().to_vec(),
            stderr: Vec::new(),
            exit_code,
        }
    }

    #[test]
    fn a_package_listing_that_failed_or_is_empty_is_an_error() {
        for out in [output("package:/a/base.apk=com.a\n", 1), output("", 0)] {
            let e = listed(&out).unwrap_err().to_string();
            assert!(e.contains("pm list packages"), "{e}");
        }
    }

    #[test]
    fn a_package_listing_names_each_package_and_its_apk() {
        let listed = listed(&output(
            "package:/data/app/~~x==/com.a-y==/base.apk=com.a\r\npackage:/system/b.apk=com.b\n",
            0,
        ))
        .unwrap();
        assert_eq!(listed["com.a"], "/data/app/~~x==/com.a-y==/base.apk");
        assert_eq!(listed["com.b"], "/system/b.apk");
    }
}
