use crate::fakes;

use std::sync::Arc;

use async_trait::async_trait;
use fakes::tree;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::audio::Listen;
use phonedriver_core::device::Device;
use phonedriver_core::error::Error;
use phonedriver_core::sensor::{Link, Posture, SensorOp};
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
        "network offline · undo with `network clear`"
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

async fn call(d: &Daemon, method: &str, params: Value) -> Result<Value, String> {
    d.call("s", method, params).await.map_err(|e| e.message)
}

#[tokio::test]
async fn a_posture_is_told_to_the_device_and_the_step_is_kept() {
    let (d, fake, _home) = rig();
    let said = call(&d, "posture", json!({"state": "half"})).await.unwrap();
    assert_eq!(
        said["summary"],
        "posture half · the hinge is at 90°; undo with `posture open`"
    );
    assert_eq!(
        fake.calls(),
        [Call::Sensor(SensorOp::Posture(Posture::Half))]
    );
    let j = d.call("s", "journal", json!({})).await.unwrap();
    assert_eq!(j["steps"][0]["method"], "posture");
    assert_eq!(j["steps"][0]["params"]["state"], "half");
}

#[tokio::test]
async fn opening_a_posture_offers_nothing_to_undo() {
    let (d, _fake, _home) = rig();
    let said = call(&d, "posture", json!({"state": "open"})).await.unwrap();
    assert_eq!(said["summary"], "posture open · the hinge is at 180°");
}

#[tokio::test]
async fn an_unknown_posture_names_the_ones_there_are() {
    let (d, fake, _home) = rig();
    let said = call(&d, "posture", json!({"state": "tent2"}))
        .await
        .unwrap_err();
    assert!(said.contains("folded, half or open"), "{said}");
    assert_eq!(fake.calls(), []);
}

#[tokio::test]
async fn listening_says_what_was_heard_and_keeps_the_recording_only_when_asked() {
    let (d, fake, _home) = rig();
    let said = call(&d, "listen", json!({"seconds": 2.0})).await.unwrap();
    assert_eq!(fake.calls(), [Call::Listen(Listen::Seconds(2000))]);
    let summary = said["summary"].as_str().unwrap();
    assert!(
        summary.starts_with("heard 2.0 s · peak -6.0 dBFS · loudest 44"),
        "{summary}"
    );
    assert!(summary.contains("sound 0.0–2.0 s"), "{summary}");
    assert_eq!(said["timeline_db"].as_array().unwrap().len(), 20);
    assert!(said.get("wav_b64").is_none());
    let with = call(&d, "listen", json!({"seconds": 1.0, "wav": true}))
        .await
        .unwrap();
    assert!(with["wav_b64"].as_str().unwrap().starts_with("UklGR"));
}

#[tokio::test]
async fn a_listen_that_is_too_long_is_refused() {
    let (d, fake, _home) = rig();
    let said = call(&d, "listen", json!({"seconds": 31.0}))
        .await
        .unwrap_err();
    assert!(said.contains("0.1 to 30 seconds"), "{said}");
    assert_eq!(fake.calls(), []);
}

#[tokio::test]
async fn listening_can_be_started_and_stopped_around_a_sound() {
    let (d, fake, _home) = rig();
    let started = call(&d, "listen", json!({"start": true})).await.unwrap();
    assert!(
        started["summary"]
            .as_str()
            .unwrap()
            .starts_with("listening")
    );
    assert!(started.get("hz").is_none());
    let stopped = call(&d, "listen", json!({"stop": true})).await.unwrap();
    assert!(
        stopped["summary"]
            .as_str()
            .unwrap()
            .starts_with("heard 1.0 s")
    );
    assert_eq!(
        fake.calls(),
        [Call::Listen(Listen::Start), Call::Listen(Listen::Stop)]
    );
    let both = call(&d, "listen", json!({"start": true, "stop": true}))
        .await
        .unwrap_err();
    assert!(both.contains("one of them"), "{both}");
}
