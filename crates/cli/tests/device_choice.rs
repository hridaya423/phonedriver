use std::sync::Arc;

use async_trait::async_trait;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{Capabilities, Device};
use phonedriver_core::error::Error;
use serde_json::json;

struct Devices {
    ids: Vec<&'static str>,
    blocked: Vec<&'static str>,
}

#[async_trait]
impl DeviceSource for Devices {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(self
            .ids
            .iter()
            .map(|given| {
                let (id, model) = match given.split_once('=') {
                    Some((id, model)) => (id, model.to_string()),
                    None => (*given, format!("Model {given}")),
                };
                Listed {
                    id: id.into(),
                    model,
                    os: None,
                    tier: "fake".into(),
                    capabilities: Capabilities::all(),
                }
            })
            .collect())
    }

    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
        Err(Error::DeviceGone { id: id.into() })
    }

    fn blocker(&self, id: &str) -> Option<&'static str> {
        self.blocked.contains(&id).then_some("blocked")
    }
}

fn daemon(ids: &[&'static str], blocked: &[&'static str]) -> (Arc<Daemon>, tempfile::TempDir) {
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(Devices {
            ids: ids.to_vec(),
            blocked: blocked.to_vec(),
        }),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    (d, home)
}

#[tokio::test]
async fn the_default_is_the_one_device_that_can_be_driven() {
    let (d, _home) = daemon(&["ios:phone", "sim:A"], &["ios:phone"]);
    let e = d.call("s", "snapshot", json!({})).await.unwrap_err();
    assert_eq!(e.code, -32003, "{e:?}");
    assert_eq!(e.message, "device sim:A disconnected");
}

#[tokio::test]
async fn two_drivable_devices_or_none_stay_ambiguous() {
    for (ids, blocked) in [
        (vec!["sim:A", "sim:B"], vec![]),
        (vec!["ios:x", "ios:y"], vec!["ios:x", "ios:y"]),
    ] {
        let (d, _home) = daemon(&ids, &blocked);
        let e = d.call("s", "snapshot", json!({})).await.unwrap_err();
        assert_eq!(e.code, -32002, "{ids:?}: {e:?}");
    }
}

/// A source of one kind that says how often it was listed, and that can lose the device it holds.
struct Counted {
    ids: std::sync::Mutex<Vec<&'static str>>,
    listings: std::sync::atomic::AtomicUsize,
}

impl Counted {
    fn new(ids: &[&'static str]) -> Arc<Counted> {
        Arc::new(Counted {
            ids: std::sync::Mutex::new(ids.to_vec()),
            listings: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    fn listings(&self) -> usize {
        self.listings.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[async_trait]
impl DeviceSource for Counted {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        self.listings
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let ids = self.ids.lock().unwrap_or_else(|e| e.into_inner()).clone();
        Ok(ids
            .into_iter()
            .map(|id| Listed {
                id: id.into(),
                model: format!("Model {id}"),
                os: None,
                tier: "fake".into(),
                capabilities: Capabilities::all(),
            })
            .collect())
    }

    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
        Err(Error::DeviceGone { id: id.into() })
    }
}

#[tokio::test]
async fn a_call_that_names_none_skips_the_other_sources_only_while_one_phone_is_alone() {
    let phones = Counted::new(&["android:A"]);
    let simulators = Counted::new(&[]);
    let sources = phonedriver::daemon::sources::Sources(vec![
        ("android:", phones.clone()),
        ("sim:", simulators.clone()),
    ]);
    let (d, _home) = daemon_of(Arc::new(sources));
    let set = |of: &Counted, ids: &[&'static str]| {
        *of.ids.lock().unwrap_or_else(|e| e.into_inner()) = ids.to_vec();
    };
    let gone = async |d: &Arc<Daemon>| d.call("s", "snapshot", json!({})).await.unwrap_err();
    assert_eq!(gone(&d).await.message, "device android:A disconnected");
    let listed = simulators.listings();
    assert_eq!(gone(&d).await.message, "device android:A disconnected");
    assert_eq!(simulators.listings(), listed);
    set(&phones, &["android:A", "android:B"]);
    assert_eq!(
        gone(&d).await.code,
        -32002,
        "a second phone makes the call ambiguous at once"
    );
    set(&phones, &["android:A"]);
    set(&simulators, &["sim:S"]);
    d.call("s", "snapshot", json!({"device": "android:A"}))
        .await
        .unwrap_err();
    assert_eq!(
        gone(&d).await.code,
        -32002,
        "a phone in use is not picked over a Simulator beside it"
    );
    set(&phones, &[]);
    assert_eq!(gone(&d).await.message, "device sim:S disconnected");
}

fn daemon_of(source: Arc<dyn DeviceSource>) -> (Arc<Daemon>, tempfile::TempDir) {
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        source,
        Config {
            home: home.path().to_path_buf(),
        },
    );
    (d, home)
}
