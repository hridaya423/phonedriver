//! What an Android device is told about the world (decision D486): the place it is at.
//!
//! The place goes in as a test location provider, which `cmd location` takes from the shell on an emulator and on a
//! phone, with no app on the device. Observed on the API 37 emulator: until `appops set` lets the shell package and
//! its uid mock locations, `cmd location providers add-test-provider` answers 0 and prints nothing, and the device
//! keeps its own place. So the place is read back from `dumpsys location` once the providers are set up, and a reply
//! says the device took it only when it shows it. A real failure prints an exception, still with exit code 0.

use std::sync::atomic::{AtomicBool, Ordering};

use phonedriver_core::error::{Error, Op};
use phonedriver_core::sensor::Fix;

use crate::adb::{Adb, Result};

const PROVIDERS: [&str; 3] = ["gps", "network", "fused"];
const SHELL: &str = "com.android.shell";
const SHELL_UID: &str = "2000";
const ACCURACY_M: u32 = 5;

async fn run(adb: &Adb, serial: &str, command: &str) -> Result<String> {
    let out = adb.shell(serial, command).await?;
    let said = format!(
        "{}{}",
        out.stdout_text(),
        String::from_utf8_lossy(&out.stderr)
    );
    match said.lines().find(|l| l.contains("Exception")) {
        Some(why) => Err(Error::Transport {
            detail: format!(
                "the device refused `{}`: {}",
                command.split(';').next().unwrap_or(command),
                why.trim()
            ),
        }),
        None => Ok(said),
    }
}

/// Android 8 answers this, with exit code 0, for any `cmd location` or `cmd connectivity` command.
const NO_COMMAND: &str = "No shell command implementation";

fn without_command(said: &str, reason: &'static str) -> Option<Error> {
    said.contains(NO_COMMAND).then_some(Error::Unsupported {
        op: Op::Sensor,
        reason,
    })
}

fn each(verb: &str, tail: &str) -> String {
    PROVIDERS
        .iter()
        .map(|p| format!("cmd location providers {verb} {p}{tail}"))
        .collect::<Vec<_>>()
        .join("; ")
}

async fn start(adb: &Adb, serial: &str) -> Result<()> {
    let help = run(adb, serial, "cmd location help").await?;
    if let Some(refusal) = without_command(
        &help,
        "this Android has no shell command that sets a test location (seen on Android 8)",
    ) {
        return Err(refusal);
    }
    run(
        adb,
        serial,
        &format!(
            "appops set {SHELL} android:mock_location allow; appops set --uid {SHELL_UID} android:mock_location allow"
        ),
    )
    .await?;
    let add = each(
        "add-test-provider",
        " --supportsAltitude --supportsSpeed --supportsBearing",
    );
    let enable = each("set-test-provider-enabled", " true");
    run(adb, serial, &format!("{add}; {enable}"))
        .await
        .map(drop)
}

async fn shows(adb: &Adb, serial: &str, fix: Fix) -> Result<bool> {
    let at = format!("Location[gps {:.6},{:.6}", fix.lat, fix.lon);
    let said = run(adb, serial, "dumpsys location").await?;
    Ok(said.lines().any(|l| l.contains(&at) && l.contains("mock")))
}

/// Tells the device it is at `fix`. `ready` is whether the test providers are set up since the last `clear`; the
/// first place after that is read back from the device.
pub(crate) async fn set(adb: &Adb, serial: &str, ready: &AtomicBool, fix: Fix) -> Result<()> {
    let first = !ready.load(Ordering::SeqCst);
    if first {
        start(adb, serial).await?;
    }
    let at = format!("{},{}", fix.lat, fix.lon);
    let tail = format!(" --location {at} --accuracy {ACCURACY_M}");
    run(adb, serial, &each("set-test-provider-location", &tail)).await?;
    if first {
        if !shows(adb, serial, fix).await? {
            return Err(Error::Transport {
                detail: "the device took the test location providers but does not show the place in its location service: it may refuse mock locations from the shell (on some phones Developer options has a switch for them)".into(),
            });
        }
        ready.store(true, Ordering::SeqCst);
    }
    Ok(())
}

/// Takes the test providers away, so the device finds its own place, and puts back the shell's mock-location
/// permission when it was let.
pub(crate) async fn clear(adb: &Adb, serial: &str, ready: &AtomicBool) -> Result<()> {
    run(adb, serial, &each("remove-test-provider", "")).await?;
    ready.store(false, Ordering::SeqCst);
    let held = run(adb, serial, &format!("appops get {SHELL} MOCK_LOCATION")).await?;
    if held.contains("allow") {
        run(adb, serial, &format!("appops set {SHELL} android:mock_location default; appops set --uid {SHELL_UID} android:mock_location default")).await?;
    }
    Ok(())
}

const AIRPLANE: &str = "settings get global airplane_mode_on";

pub(crate) async fn airplane(adb: &Adb, serial: &str, on: bool) -> Result<()> {
    let verb = if on { "enable" } else { "disable" };
    let said = run(
        adb,
        serial,
        &format!("cmd connectivity airplane-mode {verb}"),
    )
    .await?;
    let want = if on { "1" } else { "0" };
    if let Some(refusal) = without_command(
        &said,
        "this Android has no shell command that switches airplane mode (seen on Android 8), so `offline` is not offered",
    ) && run(adb, serial, AIRPLANE).await?.trim() != want
    {
        return Err(refusal);
    }
    for _ in 0..10 {
        if run(adb, serial, AIRPLANE).await?.trim() == want {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
    Err(Error::Transport {
        detail: format!(
            "the device did not turn airplane mode {}",
            if on { "on" } else { "off" }
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_service_with_no_shell_commands_is_unsupported_and_a_silent_success_is_not() {
        assert!(matches!(
            without_command("No shell command implementation.\n", "why"),
            Some(Error::Unsupported {
                op: Op::Sensor,
                reason: "why"
            })
        ));
        assert!(without_command("", "why").is_none());
    }
}
