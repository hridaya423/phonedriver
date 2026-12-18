//! `phonedriver wifi on`, `wifi off` and `phonedriver ios register`: one-time steps for a physical iOS device.

use std::future::Future;
use std::path::Path;
use std::time::Duration;

use phonedriver_ios::lan::{self, Lan};
use phonedriver_ios::transport::{self, Attached, Link};

/// The devices on a cable and the remembered ones on the network, for a command that runs once.
pub(crate) async fn attached(home: &Path) -> Result<Vec<Attached>, String> {
    let udids = lan::remembered(home);
    let browse = match udids.is_empty() {
        true => None,
        false => Some(Lan::watch(home, udids).map_err(|e| e.to_string())?),
    };
    transport::attached(browse.as_ref())
        .await
        .map_err(|e| format!("cannot list devices: {e}"))
}

fn name(device: &Attached) -> String {
    format!("ios:{}", device.udid)
}

fn pick<'a>(attached: &'a [Attached], wanted: Option<&str>) -> Result<&'a Attached, String> {
    if let Some(wanted) = wanted {
        let udid = wanted.strip_prefix("ios:").unwrap_or(wanted);
        return attached.iter().find(|d| d.udid == udid).ok_or_else(|| {
            format!("no iOS device {wanted} is attached; `phonedriver devices` lists them")
        });
    }
    match attached {
        [one] => Ok(one),
        [] => Err("no iOS device is attached. Plug it in with the cable, unlock it and tap Trust, then run this again".into()),
        many => Err(format!(
            "more than one iOS device is attached ({}); pass --device with one of them",
            many.iter().map(name).collect::<Vec<_>>().join(", ")
        )),
    }
}

fn done(device: &Attached, on: bool) -> String {
    let id = name(device);
    match (on, matches!(device.link, Link::Usb { .. })) {
        (true, true) => format!(
            "{id} now answers this computer over Wi-Fi. Unplug the cable; the device stays in `phonedriver devices` while both are on the same network.\nThe device answers only computers it already trusts. `phonedriver wifi off` turns this off."
        ),
        (true, false) => format!("{id} already answers this computer over Wi-Fi."),
        (false, true) => {
            format!("{id} no longer answers over Wi-Fi. It needs the cable from now on.")
        }
        (false, false) => format!(
            "{id} no longer answers over Wi-Fi. It leaves `phonedriver devices` until you plug it in."
        ),
    }
}

/// Off a Mac, turning Wi-Fi on over the cable also makes the remote pairing that reaches the device's services
/// over Wi-Fi (decision D103). On a Mac, Xcode's own pairing does that.
fn pairs(on: bool, link: Link, xcode: bool) -> bool {
    on && !xcode && matches!(link, Link::Usb { .. })
}

/// When a step that should take about a second gets a line saying what it waits for. D103 measured the whole pairing
/// at 1.2 s on iOS 26.5.
const NUDGE_AFTER: Duration = Duration::from_secs(3);
const LOCKDOWN_WITHIN: Duration = Duration::from_secs(30);
/// Long enough to pick up the device and answer a prompt on it.
const PAIR_WITHIN: Duration = Duration::from_secs(120);

/// Runs one step of `wifi on`, says what it waits for after `NUDGE_AFTER`, and fails after `limit`. Issue #81: on
/// Windows with iOS 27.2.1 the command waited with no output and no end.
async fn step<T>(
    udid: &str,
    what: &str,
    nudge: &str,
    limit: Duration,
    work: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    let mut work = std::pin::pin!(work);
    if let Ok(done) = tokio::time::timeout(NUDGE_AFTER, &mut work).await {
        return done;
    }
    eprintln!("ios:{udid}: still {what}. {nudge}");
    tokio::time::timeout(limit.saturating_sub(NUDGE_AFTER), work)
        .await
        .unwrap_or_else(|_| {
            Err(format!(
                "ios:{udid}: {what} did not finish within {} s. {nudge} Then run `phonedriver wifi on` again.",
                limit.as_secs()
            ))
        })
}

const UNLOCK: &str = "Unlock it and keep it on the cable.";
const ANSWER: &str = "Unlock it and answer any prompt on its screen (Trust or Allow).";

/// The setting is read back only on the cable: turned off over Wi-Fi, the device drops the connection that would
/// read it (observed 2026-11-12, "device socket io failed", with the setting off).
async fn flow(home: &Path, on: bool, wanted: Option<&str>) -> Result<String, String> {
    let attached = attached(home).await?;
    let device = pick(&attached, wanted)?;
    let hinted = |e: phonedriver_core::error::Error| format!("{e}. {}", e.hint());
    if on
        && !phonedriver_ios::setup::XCODE
        && matches!(device.link, Link::Network { .. })
        && phonedriver_ios::remote::read(home, &device.udid).is_none()
    {
        return Err(hinted(phonedriver_core::error::Error::NeedsUser {
            action: phonedriver_core::error::UserAction::PairForWifi,
        }));
    }
    let udid = &device.udid;
    let switching = match on {
        true => "turning on Wi-Fi connections",
        false => "turning off Wi-Fi connections",
    };
    step(udid, switching, UNLOCK, LOCKDOWN_WITHIN, async {
        transport::allow_network(device, on).await.map_err(|e| {
            let e = transport::classify(&name(device), &e);
            format!("{e}. {}", e.hint())
        })
    })
    .await?;
    if matches!(device.link, Link::Usb { .. }) {
        let is = step(
            udid,
            "reading the setting back",
            UNLOCK,
            LOCKDOWN_WITHIN,
            async {
                transport::network_allowed(device)
                    .await
                    .map_err(|e| format!("cannot read the setting back: {e}"))
            },
        )
        .await?;
        if is != on {
            return Err(format!(
                "{} did not keep the setting. Open Finder, select the device and set \"Show this iPhone when on Wi-Fi\" there.",
                name(device)
            ));
        }
    }
    if pairs(on, device.link, phonedriver_ios::setup::XCODE) {
        step(udid, "pairing for Wi-Fi", ANSWER, PAIR_WITHIN, async {
            phonedriver_ios::remote::pair(device, home)
                .await
                .map_err(hinted)
        })
        .await?;
    }
    match on {
        true => lan::remember(home, &device.udid),
        false => lan::forget(home, &device.udid)
            .and_then(|()| phonedriver_ios::remote::forget(home, &device.udid)),
    }
    .map_err(|e| e.to_string())?;
    Ok(done(device, on))
}

async fn register_flow(home: &Path, wanted: Option<&str>) -> Result<String, String> {
    let team = phonedriver_ios::team::signing_team().map_err(|e| format!("{e}. {}", e.hint()))?;
    let attached = attached(home).await?;
    let device = pick(&attached, wanted)?;
    println!(
        "registering {} with team {team}: Xcode adds the device to that Apple developer account and builds the runner for it",
        name(device)
    );
    phonedriver_ios::runner::register(home, &team, &device.udid)
        .await
        .map_err(|e| format!("{e}. {}", e.hint()))?;
    Ok(format!(
        "{} is registered. Retry the command that asked for this.",
        name(device)
    ))
}

/// `phonedriver ios register`.
pub fn register(home: &Path, wanted: Option<&str>) -> bool {
    report(|rt| rt.block_on(Box::pin(register_flow(home, wanted))))
}

pub fn run(home: &Path, on: bool, wanted: Option<&str>) -> bool {
    report(|rt| rt.block_on(Box::pin(flow(home, on, wanted))))
}

fn report(run: impl FnOnce(&tokio::runtime::Runtime) -> Result<String, String>) -> bool {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        eprintln!("error: cannot start the async runtime");
        return false;
    };
    match run(&rt) {
        Ok(message) => {
            println!("{message}");
            true
        }
        Err(message) => {
            eprintln!("error: {message}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const USB: Link = Link::Usb { mux_id: 1 };

    fn wifi() -> Link {
        Link::Network {
            addr: "192.168.1.20".parse().unwrap(),
            scope: None,
            pairing: None,
        }
    }

    fn device(udid: &str, link: Link) -> Attached {
        Attached {
            udid: udid.to_string(),
            link,
        }
    }

    #[test]
    fn the_only_attached_device_is_picked_and_a_named_one_is_found_with_or_without_the_prefix() {
        let both = [device("A", USB), device("B", wifi())];
        assert_eq!(pick(&both[..1], None).unwrap().udid, "A");
        assert_eq!(pick(&both, Some("ios:B")).unwrap().udid, "B");
        assert_eq!(pick(&both, Some("B")).unwrap().udid, "B");
    }

    #[test]
    fn no_device_asks_for_the_cable_and_two_devices_ask_for_a_choice() {
        assert!(pick(&[], None).unwrap_err().contains("Plug it in"));
        let both = [device("A", USB), device("B", USB)];
        assert_eq!(
            pick(&both, None).unwrap_err(),
            "more than one iOS device is attached (ios:A, ios:B); pass --device with one of them"
        );
        assert!(pick(&both, Some("ios:C")).unwrap_err().contains("ios:C"));
    }

    #[test]
    fn off_a_mac_turning_it_on_over_the_cable_also_pairs_for_wifi() {
        assert!(pairs(true, USB, false));
        assert!(!pairs(true, USB, true));
        assert!(!pairs(true, wifi(), false));
        assert!(!pairs(false, USB, false));
    }

    #[tokio::test(start_paused = true)]
    async fn a_step_the_device_never_answers_fails_naming_the_step_instead_of_hanging() {
        let e = step(
            "A",
            "pairing for Wi-Fi",
            "Unlock it.",
            PAIR_WITHIN,
            std::future::pending::<Result<(), String>>(),
        )
        .await
        .unwrap_err();
        assert!(
            e.starts_with("ios:A: pairing for Wi-Fi did not finish within 120 s. Unlock it."),
            "{e}"
        );
        assert!(e.contains("phonedriver wifi on"), "{e}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_step_that_answers_after_the_nudge_still_succeeds() {
        let slow = async {
            tokio::time::sleep(NUDGE_AFTER * 2).await;
            Ok::<_, String>(7)
        };
        assert_eq!(
            step("A", "pairing for Wi-Fi", "", PAIR_WITHIN, slow).await,
            Ok(7)
        );
    }

    #[test]
    fn turning_it_on_over_the_cable_says_to_unplug_and_off_over_wifi_says_the_device_leaves() {
        assert!(done(&device("A", USB), true).contains("Unplug the cable"));
        assert!(done(&device("A", wifi()), false).contains("until you plug it in"));
    }
}
