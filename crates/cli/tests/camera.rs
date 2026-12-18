use crate::fakes;

use std::sync::Arc;

use async_trait::async_trait;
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
