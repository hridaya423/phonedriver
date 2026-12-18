use crate::fakes;

use std::sync::Arc;

use async_trait::async_trait;
use fakes::tree;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{Device, DeviceCore};
use phonedriver_core::error::Error;
use phonedriver_core::sensor::{Fix, SensorOp};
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

async fn location(d: &Daemon, params: Value) -> Result<Value, String> {
    d.call("s", "location", params).await.map_err(|e| e.message)
}

fn fix(lat: f64, lon: f64) -> Call {
    Call::Sensor(SensorOp::Location(Fix { lat, lon }))
}

#[tokio::test]
async fn a_place_is_told_to_the_device_and_the_step_is_kept() {
    let (d, fake, _home) = rig();
    let said = location(&d, json!({"at": "37.7749,-122.4194"}))
        .await
        .unwrap();
    assert_eq!(
        said["summary"],
        "location 37.77490,-122.41940 · undo with `sensor location clear`"
    );
    assert_eq!(fake.calls(), [fix(37.7749, -122.4194)]);
    let j = d.call("s", "journal", json!({})).await.unwrap();
    assert_eq!(j["steps"][0]["method"], "location");
    assert_eq!(j["steps"][0]["params"]["at"], "37.7749,-122.4194");
}
