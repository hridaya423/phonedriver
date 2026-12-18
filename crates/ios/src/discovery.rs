//! Choosing the iOS tier for a physical device (architecture 7).

use phonedriver_core::error::{Error, Op};

use crate::transport::{self, Attached, Identity, Link, Tunnel};

pub const HID_SERVICE: &str = "com.apple.coredevice.hid.universalhidservice";
pub const DISPLAY_SERVICE: &str = "com.apple.coredevice.displayservice";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    CoreDevice,
    Runner,
}

impl Tier {
    pub fn name(self) -> &'static str {
        match self {
            Tier::CoreDevice => "coredevice",
            Tier::Runner => "runner",
        }
    }
}

/// A attached physical device and the tier phonedriver drives it with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub udid: String,
    pub name: String,
    pub model: String,
    pub os: String,
    pub tier: Tier,
}

/// Every device on a cable.
pub async fn list() -> Result<Vec<Found>, Error> {
    let gone = |e: &idevice::IdeviceError| transport::classify(&"ios".to_string(), e);
    let mut out = Vec::new();
    for device in transport::attached(None).await.map_err(|e| gone(&e))? {
        out.push(describe(&device).await?);
    }
    Ok(out)
}

/// An iOS 27 device gets a tunnel to read its services. Over the network the device closed the tunnel service when
/// nothing answered its heartbeat (observed 2026-11-12, iOS 27.0.1, decision D47). `Tunnel::open` now answers it
/// (decision D142), which opened the tunnel for DIYgod/pinky from Windows and is not yet seen from a Mac, so a
/// tunnel that fails or does not answer over the network leaves the device to the runner as before.
pub async fn describe(device: &Attached) -> Result<Found, Error> {
    let id = format!("ios:{}", device.udid);
    let Identity { name, model, os } = transport::identity(device)
        .await
        .map_err(|e| transport::classify(&id, &e))?;
    let services = match device.link {
        _ if major(&os)? < 27 => Vec::new(),
        Link::Usb { .. } => Tunnel::open(device)
            .await
            .map_err(|e| transport::classify(&id, &e))?
            .services(),
        Link::Network { .. } => {
            match tokio::time::timeout(transport::ANSWER_WITHIN, Tunnel::open(device)).await {
                Ok(Ok(tunnel)) => tunnel.services(),
                _ => Vec::new(),
            }
        }
    };
    Ok(Found {
        udid: device.udid.clone(),
        tier: choose_tier(&os, &services)?,
        name,
        model,
        os,
    })
}

pub(crate) fn major(os_version: &str) -> Result<u32, Error> {
    os_version
        .split('.')
        .next()
        .and_then(|m| m.parse().ok())
        .ok_or_else(|| Error::Transport {
            detail: format!("unreadable iOS version \"{os_version}\""),
        })
}

/// `os_version` is the lockdown `ProductVersion`; `services` are the RSD service names the device lists.
pub fn choose_tier(os_version: &str, services: &[String]) -> Result<Tier, Error> {
    let major = major(os_version)?;
    let has = |name: &str| services.iter().any(|s| s == name);
    if major >= 27 && has(HID_SERVICE) && has(DISPLAY_SERVICE) && has(crate::display::SERVICE) {
        Ok(Tier::CoreDevice)
    } else if major >= 17 {
        Ok(Tier::Runner)
    } else {
        Err(Error::Unsupported {
            op: Op::Screenshot,
            reason: "iOS before 17 has no developer services phonedriver can reach",
        })
    }
}
