//! The pure parts of cable-free setup: the QR payload Android's "Pair device with QR code" reads, the lines of
//! `host:mdns:services`, and the addresses in `ip -o -4 addr show`.

use crate::adb::{Adb, AdbDevice, DeviceState};
use crate::identity::{Identity, is_network, parse, rank};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceKind {
    Pairing,
    Connect,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MdnsService {
    pub instance: String,
    pub kind: ServiceKind,
    pub addr: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetAddr {
    pub iface: String,
    pub ip: String,
}

/// The text of the QR code that Developer options > Wireless debugging > Pair device with QR code scans.
pub fn qr_payload(name: &str, password: &str) -> String {
    format!("WIFI:T:ADB;S:{name};P:{password};;")
}

/// Lines of `<instance>\t<service type>\t<ip>:<port>` as `adb`'s `host:mdns:services` returns them. Only the
/// pairing and connect services are kept.
pub fn parse_mdns_services(text: &str) -> Vec<MdnsService> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split('\t');
            let (instance, service, addr) = (parts.next()?, parts.next()?, parts.next()?);
            let service = service.trim_end_matches('.');
            let service = service.strip_suffix("._tcp").unwrap_or(service);
            let kind = match service {
                "_adb-tls-pairing" => ServiceKind::Pairing,
                "_adb-tls-connect" => ServiceKind::Connect,
                _ => return None,
            };
            Some(MdnsService {
                instance: instance.to_string(),
                kind,
                addr: addr.trim().to_string(),
            })
        })
        .collect()
}

/// The non-loopback IPv4 addresses in `ip -o -4 addr show`, one per line.
pub fn parse_ip_addrs(text: &str) -> Vec<NetAddr> {
    text.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let iface = words.nth(1)?.trim_end_matches(':');
            let cidr = words.skip_while(|w| *w != "inet").nth(1)?;
            let ip = cidr.split('/').next()?;
            if ip.starts_with("127.") {
                return None;
            }
            Some(NetAddr {
                iface: iface.to_string(),
                ip: ip.to_string(),
            })
        })
        .collect()
}

fn is_tailscale_range(ip: &str) -> bool {
    let mut octets = ip.split('.').filter_map(|o| o.parse::<u8>().ok());
    matches!((octets.next(), octets.next()), (Some(100), Some(64..=127)))
}

/// An address on the mobile network. No computer on a home network or a tailnet reaches it.
pub fn is_mobile_data(addr: &NetAddr) -> bool {
    addr.iface.starts_with("rmnet") || addr.iface.starts_with("ccmni")
}

pub fn iface_label(addr: &NetAddr) -> String {
    let iface = &addr.iface;
    let kind = if iface.starts_with("wlan") {
        "Wi-Fi"
    } else if iface.starts_with("tun") || iface.starts_with("tailscale") {
        if is_tailscale_range(&addr.ip) {
            "Tailscale"
        } else {
            "VPN"
        }
    } else if is_mobile_data(addr) {
        "mobile data"
    } else {
        return iface.clone();
    };
    format!("{iface} ({kind})")
}

/// One connection per phone, for a command that runs once: connections proven to reach one running Android
/// (decision D817) are listed as the preferred one of them, in the place of the first.
pub async fn connections_per_phone(adb: &Adb, devices: Vec<AdbDevice>) -> Vec<AdbDevice> {
    if devices.len() < 2 || !devices.iter().any(|d| is_network(&d.serial)) {
        return devices;
    }
    let mut kept: Vec<(AdbDevice, Option<Identity>)> = Vec::new();
    for device in devices {
        let identity = match device.state {
            DeviceState::Device => adb
                .identity_text(&device.serial)
                .await
                .ok()
                .and_then(|text| parse(&text)),
            _ => None,
        };
        let mut same = None;
        for (i, (other, theirs)) in kept.iter().enumerate() {
            if identity.is_some()
                && *theirs == identity
                && (is_network(&device.serial) || is_network(&other.serial))
                && adb
                    .same_running(&other.serial, &device.serial)
                    .await
                    .unwrap_or(false)
            {
                same = Some(i);
                break;
            }
        }
        match same {
            Some(i) if rank(&device.serial) < rank(&kept[i].0.serial) => kept[i].0 = device,
            Some(_) => {}
            None => kept.push((device, identity)),
        }
    }
    kept.into_iter().map(|(d, _)| d).collect()
}
