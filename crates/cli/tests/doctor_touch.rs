use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use phonedriver::client::Client;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver::doctor::{Status, touch_on};
use phonedriver_core::device::{Device, DeviceCore};
use phonedriver_core::error::Error;
use phonedriver_core::testing::{Call, FakeDevice};

use crate::fakes;

const ID: &str = "sim:ABCD";

struct One(Arc<FakeDevice>);

#[async_trait]
impl DeviceSource for One {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(vec![Listed {
            id: ID.into(),
            model: "iPhone 17".into(),
            os: Some("iOS 26.5".into()),
            tier: "fake".into(),
            capabilities: self.0.info().capabilities,
        }])
    }

    async fn connect(&self, _id: &str) -> Result<Arc<dyn Device>, Error> {
        Ok(self.0.clone())
    }
}

async fn client_for(device: &Arc<FakeDevice>) -> (Client, tempfile::TempDir) {
    let home = tempfile::tempdir().unwrap();
    let daemon = Daemon::new(
        Arc::new(One(device.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    let socket = if cfg!(windows) {
        std::path::PathBuf::from(format!(
            r"\\.\pipe\phonedriver-test-{}-touch-{}",
            std::process::id(),
            home.path().file_name().unwrap().to_string_lossy()
        ))
    } else {
        home.path().join("d.sock")
    };
    tokio::spawn(daemon.serve(socket.clone()));
    for _ in 0..200 {
        if phonedriver::daemon::socket::connect(&socket).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    (Client::connect_to(&socket, "doctor").await.unwrap(), home)
}

fn input_sent(device: &FakeDevice) -> Vec<Call> {
    device
        .calls()
        .into_iter()
        .filter(|c| {
            matches!(
                c,
                Call::Gesture(_) | Call::Key(_) | Call::Button(_) | Call::Launch(_)
            )
        })
        .collect()
}

fn in_an_app() -> Arc<FakeDevice> {
    Arc::new(FakeDevice::new(vec![fakes::tree(&["Save"])]).with_id(ID))
}

#[tokio::test]
async fn a_simulator_in_an_app_that_nobody_named_gets_no_input() {
    let device = in_an_app();
    let (mut client, _home) = client_for(&device).await;
    let check = touch_on(&mut client, ID, false).await;
    assert_eq!(check.status, Status::Warn, "{check:?}");
    assert!(
        check.detail.contains("com.example") && check.detail.contains("left it alone"),
        "{check:?}"
    );
    assert!(
        check
            .fix
            .as_deref()
            .unwrap()
            .contains("phonedriver doctor --device sim:ABCD"),
        "{check:?}"
    );
    assert_eq!(input_sent(&device), Vec::<Call>::new());
}

#[tokio::test]
async fn a_simulator_in_an_app_that_was_named_is_walked() {
    let device = in_an_app();
    let (mut client, _home) = client_for(&device).await;
    let _ = touch_on(&mut client, ID, true).await;
    assert!(!input_sent(&device).is_empty(), "{:?}", device.calls());
}
