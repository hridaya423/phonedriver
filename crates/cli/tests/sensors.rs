use crate::fakes;

use std::sync::Arc;

use async_trait::async_trait;
use fakes::tree;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{Device, DeviceCore};
use phonedriver_core::error::Error;
use phonedriver_core::sensor::{Link, SensorOp};
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};

struct One(Arc<FakeDevice>);

#[async_trait]
impl DeviceSource for One {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(vec![Listed {
            id: "fake:1".into(),
            model: "Fake".into(),
            os: None,
            tier: "fake".into(),
            capabilities: self.0.info().capabilities,
        }])
    }

    async fn connect(&self, _id: &str) -> Result<Arc<dyn Device>, Error> {
        Ok(self.0.clone())
    }
}

fn rig() -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["Home"])]));
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(One(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    (d, fake, home)
}

async fn network(d: &Daemon, params: Value) -> Result<Value, String> {
    d.call("s", "network", params).await.map_err(|e| e.message)
}

#[tokio::test]
async fn a_profile_is_told_to_the_device_and_the_step_is_kept() {
    let (d, fake, _home) = rig();
    let said = network(&d, json!({"profile": "offline"})).await.unwrap();
    assert_eq!(
        said["summary"],
        "network offline · undo with `sensor network clear`"
    );
    assert_eq!(
        fake.calls(),
        [Call::Sensor(SensorOp::Network(Link::Offline))]
    );
    let j = d.call("s", "journal", json!({})).await.unwrap();
    assert_eq!(j["steps"][0]["method"], "network");
    assert_eq!(j["steps"][0]["params"]["profile"], "offline");
}

#[tokio::test]
async fn clear_puts_the_network_back() {
    let (d, fake, _home) = rig();
    let said = network(&d, json!({"clear": true})).await.unwrap();
    assert_eq!(said["summary"], "network is the device's own again");
    assert_eq!(fake.calls(), [Call::Sensor(SensorOp::NetworkClear)]);
}

/// `full` is the network at full speed, as `clear` puts it (D1144), and `lossy` is told to the device.
#[tokio::test]
async fn full_puts_the_network_back_and_lossy_is_told_to_the_device() {
    let (d, fake, _home) = rig();
    let said = network(&d, json!({"profile": "lossy"})).await.unwrap();
    assert_eq!(
        said["summary"],
        "network lossy · undo with `sensor network clear`"
    );
    let said = network(&d, json!({"profile": "full"})).await.unwrap();
    assert_eq!(said["summary"], "network is the device's own again");
    assert_eq!(
        fake.calls(),
        [
            Call::Sensor(SensorOp::Network(Link::Lossy)),
            Call::Sensor(SensorOp::NetworkClear)
        ]
    );
    let j = d.call("s", "journal", json!({})).await.unwrap();
    assert_eq!(j["steps"][1]["params"], json!({"clear": true}));
}

#[tokio::test]
async fn an_unknown_profile_names_the_ones_there_are() {
    let (d, fake, _home) = rig();
    let said = network(&d, json!({"profile": "5g"})).await.unwrap_err();
    for name in ["offline", "2g", "3g", "lte", "lossy"] {
        assert!(said.contains(name), "{said}");
    }
    assert_eq!(fake.calls(), []);
}

#[tokio::test]
async fn a_profile_with_clear_is_refused() {
    let (d, fake, _home) = rig();
    let said = network(&d, json!({"profile": "3g", "clear": true}))
        .await
        .unwrap_err();
    assert!(said.contains("not both"), "{said}");
    assert_eq!(fake.calls(), []);
}
