use crate::fakes;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use fakes::tree;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed, progress};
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

#[tokio::test]
async fn a_walk_tells_the_device_each_place_of_the_route_in_order() {
    let (d, fake, _home) = rig();
    let said = location(
        &d,
        json!({"route": "0,0;0,0.0009;0.0009,0.0009", "speed": 100000.0}),
    )
    .await
    .unwrap();
    assert_eq!(
        said["summary"],
        "walked 3 places, 200 m in 0 s at 100000 m/s · now at 0.00090,0.00090 · undo with `sensor location clear`"
    );
    assert_eq!(
        fake.calls(),
        [fix(0.0, 0.0), fix(0.0, 0.0009), fix(0.0009, 0.0009)]
    );
}

#[tokio::test]
async fn a_gpx_file_is_a_route_and_clear_gives_the_device_its_own_place_back() {
    let (d, fake, _home) = rig();
    let gpx = r#"<gpx><trk><trkseg><trkpt lat="1" lon="1"/><trkpt lat="1" lon="1.00001"/></trkseg></trk></gpx>"#;
    location(&d, json!({"route": gpx, "speed": 100000.0}))
        .await
        .unwrap();
    let said = location(&d, json!({"clear": true})).await.unwrap();
    assert_eq!(said["summary"], "location is the device's own again");
    assert_eq!(
        fake.calls(),
        [
            fix(1.0, 1.0),
            fix(1.0, 1.00001),
            Call::Sensor(SensorOp::LocationClear)
        ]
    );
}

#[tokio::test]
async fn a_place_that_is_wrong_or_a_walk_that_cannot_play_is_refused_before_the_device_is_told() {
    let (d, fake, _home) = rig();
    for (params, words) in [
        (json!({}), "one of `at`"),
        (json!({"at": "1,2", "clear": true}), "one of `at`"),
        (json!({"at": "-122.4,37.7"}), "off the map"),
        (json!({"route": "1,2"}), "two places or more"),
        (json!({"route": "0,0;0,0.5", "speed": 5.0}), "raise --speed"),
        (json!({"route": "0,0;0,1", "speed": -1.0}), "more than 0"),
    ] {
        let said = location(&d, params.clone()).await.unwrap_err();
        assert!(said.contains(words), "{params}: {said}");
    }
    assert_eq!(fake.calls(), []);
}

/// The flag a connection sets when its client goes away, set after `after`.
fn leaving(after: Duration) -> Arc<std::sync::atomic::AtomicBool> {
    let gone = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let leave = gone.clone();
    tokio::spawn(async move {
        tokio::time::sleep(after).await;
        leave.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    gone
}

#[tokio::test(start_paused = true)]
async fn a_walk_stops_when_its_client_goes_away() {
    let (d, fake, _home) = rig();
    let e = progress::hung_up_by(
        Some(leaving(Duration::from_millis(2500))),
        location(&d, json!({"route": "0,0;0,0.0009", "speed": 1.0})),
    )
    .await
    .unwrap_err();
    assert!(e.contains("the client went away"), "{e}");
    assert!(fake.calls().len() <= 4, "{:?}", fake.calls());
}
