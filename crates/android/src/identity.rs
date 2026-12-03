//! Whether two adb connections reach one running Android (decision D817).

use std::sync::Mutex;
use std::time::Duration;

use crate::adb::{Adb, Result, ShellInput, ShellPacket};
use phonedriver_core::error::Error;
use tokio::sync::watch;
use tokio::task::JoinHandle;

const ASK: &str =
    "getprop ro.serialno; getprop ro.boot.serialno; cat /proc/sys/kernel/random/boot_id";

/// What a device says about itself that every connection to it repeats. Equal identities do not prove one device:
/// every emulator of one version has the same serial, and two copies of one saved state have the same boot id too.
/// [`same_running`] is the proof.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub serial: String,
    pub boot: String,
}

/// The reply to the identity question: `ro.serialno`, `ro.boot.serialno` and the kernel's boot id, a line each.
/// `None` without a serial or a boot id.
pub fn parse(out: &str) -> Option<Identity> {
    let mut lines = out.lines().map(str::trim);
    let (serial, at_boot, boot) = (lines.next()?, lines.next()?, lines.next()?);
    let serial = if serial.is_empty() { at_boot } else { serial };
    (!serial.is_empty() && !boot.is_empty()).then(|| Identity {
        serial: serial.to_string(),
        boot: boot.to_string(),
    })
}

/// A connection over the network: `<ip>:<port>` or the name adb gives a phone it found by mDNS.
pub fn is_network(connection: &str) -> bool {
    connection.contains(':') || connection.ends_with("._adb-tls-connect._tcp")
}

/// Which of a device's connections is preferred: the cable or the emulator's own, then an address, then mDNS.
pub fn rank(connection: &str) -> u8 {
    match (is_network(connection), connection.contains(':')) {
        (false, _) => 0,
        (true, true) => 1,
        (true, false) => 2,
    }
}

fn failed(detail: String) -> Error {
    Error::Transport { detail }
}

/// A shell held open over a connection, with what the device said about itself through it. adb ends it when the
/// connection goes, also when it takes the connection up again at once under the same transport id, so while it
/// lasts the connection reaches that device.
pub struct Tether {
    said: String,
    asked: Mutex<(ShellInput, u64)>,
    answered: watch::Receiver<u64>,
    reading: JoinHandle<()>,
}

impl std::fmt::Debug for Tether {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tether").field("said", &self.said).finish()
    }
}

impl Drop for Tether {
    fn drop(&mut self) {
        self.reading.abort();
    }
}

impl Tether {
    /// The text [`parse`] reads.
    pub fn said(&self) -> &str {
        &self.said
    }

    pub fn lost(&self) -> bool {
        self.reading.is_finished()
    }

    /// Whether the device answers through it within `within`. A connection taken up again does not.
    pub async fn answers(&self, within: Duration) -> bool {
        let mine = {
            let mut asked = self.asked.lock().unwrap_or_else(|e| e.into_inner());
            if asked.0.write(b"\n").is_err() {
                return false;
            }
            asked.1 += 1;
            asked.1
        };
        let mut answered = self.answered.clone();
        let heard = answered.wait_for(|n| *n >= mine);
        matches!(tokio::time::timeout(within, heard).await, Ok(Ok(_)))
    }
}

impl Adb {
    /// What the device behind `connection` says about itself, as the text [`parse`] reads.
    pub async fn identity_text(&self, connection: &str) -> Result<String> {
        let out = self.shell(connection, ASK).await?;
        let text = out.stdout_text();
        match parse(&text) {
            Some(_) if out.exit_code == 0 => Ok(text),
            _ => Err(failed(format!(
                "{connection} did not report its serial number and boot id"
            ))),
        }
    }

    /// Asks the device behind `connection` who it is, in a shell that stays open.
    pub async fn tether(&self, connection: &str) -> Result<Tether> {
        let command = format!("{ASK}; echo held; while read _; do echo here; done");
        let mut shell = self.shell_stream(connection, &command).await?;
        let silent = || {
            failed(format!(
                "{connection} did not report its serial number and boot id"
            ))
        };
        let mut said = String::new();
        let end = loop {
            if let Some(end) = said.find("held\n") {
                break end;
            }
            match shell.next().await? {
                Some(ShellPacket::Stdout(d)) => said.push_str(&String::from_utf8_lossy(&d)),
                Some(ShellPacket::Stderr(_)) => {}
                _ => return Err(silent()),
            }
        };
        said.truncate(end);
        parse(&said).ok_or_else(silent)?;
        let (mut shell, input) = shell.with_input()?;
        let (heard, answered) = watch::channel(0);
        let reading = tokio::spawn(async move {
            while let Ok(Some(packet)) = shell.next().await {
                match packet {
                    ShellPacket::Stdout(d) => {
                        let lines = d.iter().filter(|b| **b == b'\n').count() as u64;
                        heard.send_modify(|n| *n += lines);
                    }
                    ShellPacket::Stderr(_) => {}
                    ShellPacket::Exit(_) => break,
                }
            }
        });
        Ok(Tether {
            said,
            asked: Mutex::new((input, 0)),
            answered,
            reading,
        })
    }

    /// Whether `a` and `b` are connections to one running kernel: a shell started over `a` is looked for over `b`.
    /// Nothing is written on the device, and the shell ends when this returns.
    pub async fn same_running(&self, a: &str, b: &str) -> Result<bool> {
        let mark = crate::agent::random_hex(8)?;
        let mut held = self
            .shell_stream(
                a,
                &format!("echo held; : phonedriver-witness-{mark}; read _"),
            )
            .await?;
        loop {
            match held.next().await? {
                Some(ShellPacket::Stdout(_)) => break,
                Some(ShellPacket::Stderr(_)) => {}
                _ => return Err(failed(format!("the shell on {a} ended at once"))),
            }
        }
        // The bracket keeps the looking shell's own command line from matching.
        let found = self
            .shell(
                b,
                &format!("pgrep -f 'phonedriver-witnes[s]-{mark}' >/dev/null"),
            )
            .await?;
        match found.exit_code {
            0 => Ok(true),
            1 => Ok(false),
            code => Err(failed(format!("`pgrep` on {b} exited {code}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_serial_falls_back_to_the_boot_loaders_and_neither_it_nor_the_boot_id_may_be_missing() {
        let read = |s: &str| parse(s).map(|i| (i.serial, i.boot));
        assert_eq!(read("A1\nB2\nboot\n"), Some(("A1".into(), "boot".into())));
        assert_eq!(read("\nB2\nboot\n"), Some(("B2".into(), "boot".into())));
        assert_eq!(read("\n\nboot\n"), None);
        assert_eq!(read("A1\nB2\n\n"), None);
        assert_eq!(read("A1\nB2\n"), None);
    }

    #[test]
    fn the_cable_and_the_emulators_name_come_before_an_address_and_that_before_mdns() {
        let mut all = [
            "adb-HX8TEST000000001-TCBc5w._adb-tls-connect._tcp",
            "192.168.1.20:5555",
            "emulator-5554",
        ];
        all.sort_by_key(|c| rank(c));
        assert_eq!(all[0], "emulator-5554");
        assert_eq!(all[1], "192.168.1.20:5555");
    }
}
