use crate::fakes;

use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine;
use fakes::tree;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{Device, DeviceCore, ShellReply};
use phonedriver_core::error::Error;
use phonedriver_core::testing::FakeDevice;
use serde_json::{Value, json};

struct One(&'static str, Arc<FakeDevice>);

#[async_trait]
impl DeviceSource for One {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(vec![Listed {
            id: self.0.into(),
            model: "Fake".into(),
            os: None,
            tier: "fake".into(),
            capabilities: self.1.info().capabilities,
        }])
    }

    async fn connect(&self, _id: &str) -> Result<Arc<dyn Device>, Error> {
        Ok(self.1.clone())
    }
}

struct Rig {
    d: Arc<Daemon>,
    home: tempfile::TempDir,
    fake: Arc<FakeDevice>,
}

fn rig(id: &'static str) -> Rig {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["Home"])]));
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(One(id, fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    Rig { d, home, fake }
}

impl Rig {
    fn booted(&self, serial: &str, boot_id: &str) {
        let dir = self.home.path().join("camera");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{serial}.boot")), format!("{boot_id}\n")).unwrap();
        self.fake.answer_shell(ShellReply {
            stdout: format!("{boot_id}\n"),
            ..Default::default()
        });
    }

    fn feed(&self, serial: &str) -> std::path::PathBuf {
        self.home
            .path()
            .join("camera")
            .join(format!("{serial}.png"))
    }

    async fn camera(&self, params: Value) -> Result<Value, String> {
        self.d
            .call("s", "camera", params)
            .await
            .map_err(|e| e.message)
    }
}

fn size(png: &[u8]) -> (u32, u32) {
    png::Decoder::new(std::io::Cursor::new(png))
        .read_info()
        .unwrap()
        .info()
        .size()
}

fn picture() -> String {
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, 4, 8);
    e.set_color(png::ColorType::Grayscale);
    e.set_depth(png::BitDepth::Eight);
    e.write_header()
        .unwrap()
        .write_image_data(&[0u8; 32])
        .unwrap();
    base64::engine::general_purpose::STANDARD.encode(out)
}

#[tokio::test]
async fn a_qr_code_is_written_to_the_feed_of_an_emulator_boot_started_and_the_step_is_kept() {
    let rig = rig("android:emulator-5554");
    rig.booted("emulator-5554", "9f2c");
    let said = rig
        .camera(json!({"qr": "phonedriver://login/ab12"}))
        .await
        .unwrap();
    assert_eq!(
        said["summary"],
        "camera shows QR \"phonedriver://login/ab12\" · an app sees it the next time it opens the camera"
    );
    assert_eq!(
        size(&std::fs::read(rig.feed("emulator-5554")).unwrap()),
        (1280, 960)
    );
    let j = rig.d.call("s", "journal", json!({})).await.unwrap();
    assert_eq!(j["steps"][0]["method"], "camera");
    assert_eq!(j["steps"][0]["params"]["qr"], "phonedriver://login/ab12");
}

#[tokio::test]
async fn a_picture_is_fitted_and_clear_blanks_the_feed() {
    let rig = rig("android:emulator-5554");
    rig.booted("emulator-5554", "9f2c");
    let said = rig.camera(json!({"image_b64": picture()})).await.unwrap();
    assert!(
        said["summary"]
            .as_str()
            .unwrap()
            .starts_with("camera shows a picture")
    );
    let shown = std::fs::read(rig.feed("emulator-5554")).unwrap();
    let said = rig.camera(json!({"clear": true})).await.unwrap();
    assert!(
        said["summary"]
            .as_str()
            .unwrap()
            .starts_with("camera shows nothing")
    );
    assert_ne!(std::fs::read(rig.feed("emulator-5554")).unwrap(), shown);
}

#[tokio::test]
async fn an_emulator_boot_did_not_start_or_that_restarted_since_is_refused_with_what_to_do() {
    let rig = rig("android:emulator-5554");
    let said = rig.camera(json!({"qr": "x"})).await.unwrap_err();
    assert!(
        said.contains("was not started by `phonedriver boot`")
            && said.contains("phonedriver boot <avd name>"),
        "{said}"
    );
    rig.booted("emulator-5554", "9f2c");
    rig.fake.answer_shell(ShellReply {
        stdout: "another\n".into(),
        ..Default::default()
    });
    let said = rig.camera(json!({"qr": "x"})).await.unwrap_err();
    assert!(said.contains("has restarted since"), "{said}");
    assert!(!rig.feed("emulator-5554").exists());
}

#[tokio::test]
async fn a_phone_the_simulator_and_an_iphone_have_no_camera_to_feed_and_say_so() {
    for (id, words) in [
        ("android:R5CT123", "a phone's camera is its own lens"),
        ("sim:ABC-123", "the iOS Simulator has no camera to feed"),
        ("ios:00008110-ABC", "an iPhone's camera is its own lens"),
    ] {
        let rig = rig(id);
        let said = rig.camera(json!({"qr": "x"})).await.unwrap_err();
        assert!(
            said.contains(words) && said.contains("Android emulator"),
            "{id}: {said}"
        );
    }
}

#[tokio::test]
async fn a_jpeg_and_a_call_that_asks_for_nothing_or_two_things_are_refused_before_the_feed_is_touched()
 {
    let rig = rig("android:emulator-5554");
    rig.booted("emulator-5554", "9f2c");
    let jpeg =
        base64::engine::general_purpose::STANDARD.encode([0xff, 0xd8, 0xff, 0xe0, 0, 0, 0, 0, 0]);
    let said = rig.camera(json!({"image_b64": jpeg})).await.unwrap_err();
    assert!(said.contains("a JPEG"), "{said}");
    let said = rig.camera(json!({})).await.unwrap_err();
    assert!(said.contains("one of `qr`"), "{said}");
    let said = rig
        .camera(json!({"qr": "x", "clear": true}))
        .await
        .unwrap_err();
    assert!(said.contains("one of `qr`"), "{said}");
    assert!(!rig.feed("emulator-5554").exists());
}
