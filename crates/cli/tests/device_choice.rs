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
