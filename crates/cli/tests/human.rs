use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use phonedriver::daemon::notify::Notice;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{Capabilities, Device};
use phonedriver_core::error::{Error, UserAction};
use serde_json::json;

use crate::fakes::{OneDevice, pixel_device, tree};

struct Phone {
    name: &'static str,
    locked: AtomicBool,
    inner: OneDevice,
}

#[async_trait]
impl DeviceSource for Phone {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(vec![Listed {
            id: "fake:1".into(),
            model: self.name.into(),
            os: None,
            tier: "fake".into(),
            capabilities: Capabilities::all(),
        }])
    }

    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
        if self.locked.load(Ordering::SeqCst) {
            return Err(Error::NeedsUser {
                action: UserAction::UnlockDevice,
            });
        }
        self.inner.connect(id).await
    }
}

fn daemon(
    name: &'static str,
    labels: &[&str],
) -> (Arc<Daemon>, Arc<Phone>, Seen, tempfile::TempDir) {
    let home = tempfile::tempdir().unwrap();
    let phone = Arc::new(Phone {
        name,
        locked: AtomicBool::new(true),
        inner: OneDevice(pixel_device(vec![tree(labels)])),
    });
    let d = Daemon::new(
        phone.clone(),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    let seen = Seen::default();
    let log = seen.0.clone();
    d.notify_with(move |n| log.lock().unwrap().push(n.clone()));
    (d, phone, seen, home)
}

#[derive(Default)]
struct Seen(Arc<Mutex<Vec<Notice>>>);

impl Seen {
    fn bodies(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|n| n.body.clone())
            .collect()
    }
}

async fn settle_tasks() {
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
}

#[tokio::test]
async fn a_locked_phone_notifies_once_however_many_calls_find_it_locked() {
    let (d, phone, seen, _home) = daemon("Pixel 9", &["Home"]);
    for _ in 0..10 {
        let e = d.call("s", "snapshot", json!({})).await.unwrap_err();
        assert_eq!(e.code, -32005);
    }
    settle_tasks().await;
    assert_eq!(
        seen.bodies(),
        ["Pixel 9: Unlock the device, then retry the command."]
    );
    phone.locked.store(false, Ordering::SeqCst);
    d.call("s", "snapshot", json!({})).await.unwrap();
    phone.locked.store(true, Ordering::SeqCst);
    d.call("s", "release", json!({})).await.unwrap();
    d.call("s", "snapshot", json!({})).await.unwrap_err();
    settle_tasks().await;
    assert_eq!(seen.bodies().len(), 2, "{:?}", seen.bodies());
}

#[tokio::test]
async fn a_device_name_with_quotes_and_a_newline_is_one_line_of_the_notice() {
    let (d, _phone, seen, _home) = daemon("Pixel \"9\"\n'; touch /tmp/pwned #", &["Home"]);
    d.call("s", "snapshot", json!({})).await.unwrap_err();
    settle_tasks().await;
    let bodies = seen.bodies();
    assert_eq!(bodies.len(), 1);
    assert!(!bodies[0].contains('\n'), "{bodies:?}");
    assert!(
        bodies[0].starts_with("Pixel \"9\" '; touch /tmp/pwned #: "),
        "{bodies:?}"
    );
}

#[tokio::test]
async fn a_tap_the_guard_holds_notifies_with_its_own_question_and_nothing_else_from_the_screen() {
    let (d, phone, seen, _home) = daemon("Pixel 9", &["Pay €250.00", "Account balance 1,234.56"]);
    phone.locked.store(false, Ordering::SeqCst);
    let e = d
        .call(
            "s",
            "act",
            json!({"action": {"kind": "tap", "target": {"text": "Pay €250.00"}}}),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, -32019, "{e:?}");
    d.call(
        "s",
        "act",
        json!({"action": {"kind": "tap", "target": {"text": "Pay €250.00"}}}),
    )
    .await
    .unwrap_err();
    settle_tasks().await;
    let bodies = seen.bodies();
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    assert!(
        bodies[0].starts_with("Pixel 9: \"Pay €250.00\""),
        "{bodies:?}"
    );
    assert!(!bodies[0].contains("1,234.56"), "{bodies:?}");
}

#[tokio::test]
async fn a_daemon_nobody_turned_notifications_on_for_says_nothing_and_still_answers() {
    let home = tempfile::tempdir().unwrap();
    let phone = Arc::new(Phone {
        name: "Pixel 9",
        locked: AtomicBool::new(true),
        inner: OneDevice(pixel_device(vec![tree(&["Home"])])),
    });
    let d = Daemon::new(
        phone,
        Config {
            home: home.path().to_path_buf(),
        },
    );
    let e = d.call("s", "snapshot", json!({})).await.unwrap_err();
    assert_eq!(e.code, -32005);
}
