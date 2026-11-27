//! Answers a device's heartbeat while it is used over Wi-Fi (decision D142).
//!
//! A device closes amfi, the image mounter and `CoreDeviceProxy` right after the TLS handshake unless something
//! answers its `Marco` on `com.apple.mobile.heartbeat` with `Polo`: phonedriver saw the closing on 2026-11-12
//! (decision D47), and DIYgod/pinky's notes (Apache-2.0, commit `f7b64a5e`, `netmux/heartbeat.go`) name the cause,
//! seen on an iPhone 18 Pro Max on iOS 27.2. On the cable usbmuxd answers; on a network link that phonedriver
//! opens itself, nobody does.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use idevice::heartbeat::HeartbeatClient;
use idevice::{HeartbeatError, IdeviceError, IdeviceService};
use tokio::task::JoinHandle;

use crate::transport::{self, Attached, Link};

/// Pinky gives the first `Marco` a minute, and takes three intervals of silence for a dead connection.
const FIRST_MARCO: u64 = 60;
const SILENT_INTERVALS: u64 = 3;
/// Starting the service can hang (Pinky bounds it at 20 s).
const START_WITHIN: Duration = Duration::from_secs(20);
const RETRY_FIRST: Duration = Duration::from_secs(1);
const RETRY_LONGEST: Duration = Duration::from_secs(30);
/// How long a service that needs the heartbeat waits for the first answer before it is tried anyway. No source
/// says how soon the first `Marco` comes; the device checklist of D142 measures it.
pub const FIRST_ANSWER_WITHIN: Duration = Duration::from_secs(3);
/// After this many starts in a row that failed, the device is taken to be gone, and the next use starts again.
const GIVE_UP_AFTER: u32 = 5;

/// Answers every `Marco` with `Polo` until the device is silent for three of its intervals or the connection ends,
/// and returns why. `answered` hears of each answer. A device that says `SleepyTime` is going to sleep and is
/// owed nothing; anything else it sends is answered as a `Marco` is, which is what pymobiledevice3 does.
pub async fn answer(mut client: HeartbeatClient, mut answered: impl FnMut()) -> IdeviceError {
    let mut wait = FIRST_MARCO;
    loop {
        match client.get_marco(wait).await {
            Ok(interval) => wait = interval.max(1) * SILENT_INTERVALS,
            Err(IdeviceError::Heartbeat(HeartbeatError::SleepyTime)) => continue,
            Err(IdeviceError::UnexpectedResponse(_)) => {}
            Err(e) => return e,
        }
        if let Err(e) = client.send_polo().await {
            return e;
        }
        answered();
    }
}

struct Held {
    task: JoinHandle<()>,
    first: tokio::sync::watch::Receiver<bool>,
}

fn held() -> &'static Mutex<HashMap<String, Held>> {
    static HELD: OnceLock<Mutex<HashMap<String, Held>>> = OnceLock::new();
    HELD.get_or_init(Mutex::default)
}

async fn keep(device: Attached, first: tokio::sync::watch::Sender<bool>) {
    let (mut retry, mut failed) = (RETRY_FIRST, 0);
    while failed < GIVE_UP_AFTER {
        let started = tokio::time::timeout(START_WITHIN, async {
            let provider = device.provider().await?;
            let socket =
                transport::lockdown_service(provider.as_ref(), HeartbeatClient::service_name())
                    .await?;
            Ok::<_, IdeviceError>(HeartbeatClient::new(socket))
        })
        .await;
        match started {
            Ok(Ok(client)) => {
                let mut any = false;
                answer(client, || {
                    any = true;
                    let _ = first.send(true);
                })
                .await;
                if any {
                    (retry, failed) = (RETRY_FIRST, 0);
                    continue;
                }
                failed += 1;
            }
            _ => failed += 1,
        }
        tokio::time::sleep(retry).await;
        retry = (retry * 2).min(RETRY_LONGEST);
    }
    held()
        .lock()
        .expect("no panic holds it")
        .remove(&device.udid);
}

/// Makes sure the heartbeat of a device on a network link is being answered, and waits up to `within` for the
/// first answer. A device on the cable needs none. Says whether an answer has been given.
pub async fn hold(device: &Attached, within: Duration) -> bool {
    if !matches!(device.link, Link::Network { .. }) {
        return true;
    }
    let mut first = {
        let mut held = held().lock().expect("no panic holds it");
        let running = held
            .get(&device.udid)
            .filter(|h| !h.task.is_finished())
            .map(|h| h.first.clone());
        running.unwrap_or_else(|| {
            let (tx, rx) = tokio::sync::watch::channel(false);
            let task = tokio::spawn(keep(device.clone(), tx));
            held.insert(
                device.udid.clone(),
                Held {
                    task,
                    first: rx.clone(),
                },
            );
            rx
        })
    };
    tokio::time::timeout(within, async {
        first.wait_for(|answered| *answered).await.is_ok()
    })
    .await
    .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use idevice::Idevice;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

    use super::*;

    async fn say(phone: &mut DuplexStream, message: &str) {
        let body = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>{message}</dict></plist>"#
        );
        phone
            .write_all(&(body.len() as u32).to_be_bytes())
            .await
            .unwrap();
        phone.write_all(body.as_bytes()).await.unwrap();
    }

    async fn hear(phone: &mut DuplexStream) -> plist::Dictionary {
        let mut len = [0u8; 4];
        phone.read_exact(&mut len).await.unwrap();
        let mut body = vec![0; u32::from_be_bytes(len) as usize];
        phone.read_exact(&mut body).await.unwrap();
        plist::from_bytes(&body).unwrap()
    }

    const MARCO: &str =
        "<key>Command</key><string>Marco</string><key>Interval</key><integer>10</integer>";

    fn client() -> (HeartbeatClient, DuplexStream) {
        let (host, phone) = tokio::io::duplex(4096);
        (
            HeartbeatClient::new(Idevice::new(Box::new(host), "heartbeat")),
            phone,
        )
    }

    #[tokio::test(start_paused = true)]
    async fn every_marco_is_answered_with_polo() {
        let (client, mut phone) = client();
        let answers = Arc::new(AtomicU32::new(0));
        let counted = answers.clone();
        let task = tokio::spawn(answer(client, move || {
            counted.fetch_add(1, Ordering::Relaxed);
        }));
        for _ in 0..3 {
            say(&mut phone, MARCO).await;
            let polo = hear(&mut phone).await;
            assert_eq!(
                polo.get("Command").and_then(|c| c.as_string()),
                Some("Polo")
            );
        }
        assert_eq!(answers.load(Ordering::Relaxed), 3);
        drop(phone);
        let ended = task.await.unwrap();
        assert!(matches!(ended, IdeviceError::Socket(_)), "{ended:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_device_that_says_it_goes_to_sleep_is_not_answered_and_not_dropped() {
        let (client, mut phone) = client();
        let task = tokio::spawn(answer(client, || {}));
        say(&mut phone, "<key>Command</key><string>SleepyTime</string>").await;
        say(&mut phone, MARCO).await;
        let polo = hear(&mut phone).await;
        assert_eq!(
            polo.get("Command").and_then(|c| c.as_string()),
            Some("Polo")
        );
        assert!(!task.is_finished());
    }

    #[tokio::test(start_paused = true)]
    async fn a_message_that_is_neither_is_answered_too() {
        let (client, mut phone) = client();
        let task = tokio::spawn(answer(client, || {}));
        say(&mut phone, "<key>Command</key><string>Marco</string>").await;
        let polo = hear(&mut phone).await;
        assert_eq!(
            polo.get("Command").and_then(|c| c.as_string()),
            Some("Polo")
        );
        assert!(!task.is_finished());
    }

    #[tokio::test(start_paused = true)]
    async fn three_intervals_of_silence_end_it() {
        let (client, mut phone) = client();
        let task = tokio::spawn(answer(client, || {}));
        say(&mut phone, MARCO).await;
        hear(&mut phone).await;
        tokio::time::sleep(Duration::from_secs(29)).await;
        assert!(!task.is_finished());
        tokio::time::sleep(Duration::from_secs(2)).await;
        let ended = task.await.unwrap();
        assert!(
            matches!(ended, IdeviceError::Heartbeat(HeartbeatError::Timeout)),
            "{ended:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_first_marco_gets_a_minute() {
        let (client, mut phone) = client();
        let task = tokio::spawn(answer(client, || {}));
        tokio::time::sleep(Duration::from_secs(59)).await;
        say(&mut phone, MARCO).await;
        hear(&mut phone).await;
        assert!(!task.is_finished());
    }

    #[tokio::test]
    async fn a_device_on_the_cable_needs_no_heartbeat() {
        let cabled = Attached {
            udid: "00008140-0000".into(),
            link: Link::Usb { mux_id: 7 },
        };
        assert!(hold(&cabled, Duration::ZERO).await);
        assert!(held().lock().unwrap().is_empty());
    }
}
