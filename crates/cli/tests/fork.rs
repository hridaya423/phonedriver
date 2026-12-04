use crate::fakes;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use fakes::tree;
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Forked, Listed};
use phonedriver_core::device::{Device, DeviceCore};
use phonedriver_core::error::{DeviceSummary, Error};
use phonedriver_core::testing::FakeDevice;
use serde_json::{Value, json};

struct Source {
    devices: Mutex<Vec<(Listed, Arc<FakeDevice>)>>,
    stops: Mutex<Vec<bool>>,
    made: Mutex<u32>,
}

fn listed(id: &str, model: &str) -> (Listed, Arc<FakeDevice>) {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["Home"])]));
    (
        Listed {
            id: id.into(),
            model: model.into(),
            os: Some("FakeOS 1".into()),
            tier: "fake".into(),
            capabilities: fake.info().capabilities,
        },
        fake,
    )
}

#[async_trait]
impl DeviceSource for Source {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(self
            .devices
            .lock()
            .unwrap()
            .iter()
            .map(|(l, _)| l.clone())
            .collect())
    }

    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
        self.devices
            .lock()
            .unwrap()
            .iter()
            .find(|(l, _)| l.id == id)
            .map(|(_, d)| d.clone() as Arc<dyn Device>)
            .ok_or(Error::DeviceGone { id: id.into() })
    }

    async fn fork(&self, id: &str, names: &[String], stop: bool) -> Result<Forked, Error> {
        self.stops.lock().unwrap().push(stop);
        if !self.devices.lock().unwrap().iter().any(|(l, _)| l.id == id) {
            return Err(Error::DeviceGone { id: id.into() });
        }
        let mut devices = Vec::new();
        for name in names {
            let n = {
                let mut made = self.made.lock().unwrap();
                *made += 1;
                *made
            };
            let (l, fake) = listed(&format!("fake:fork{n}"), name);
            devices.push(DeviceSummary {
                id: l.id.clone(),
                model: l.model.clone(),
                os: "FakeOS 1".into(),
            });
            self.devices.lock().unwrap().push((l, fake));
        }
        Ok(Forked { devices })
    }

    async fn unfork(&self, id: &str) -> Result<(), Error> {
        self.devices.lock().unwrap().retain(|(l, _)| l.id != id);
        Ok(())
    }
}

fn setup() -> (Arc<Daemon>, Arc<Source>, tempfile::TempDir) {
    let source = Arc::new(Source {
        devices: Mutex::new(vec![listed("fake:1", "Fake")]),
        stops: Mutex::default(),
        made: Mutex::default(),
    });
    let home = tempfile::tempdir().unwrap();
    let d = start(&source, &home);
    (d, source, home)
}

fn start(source: &Arc<Source>, home: &tempfile::TempDir) -> Arc<Daemon> {
    Daemon::new(
        source.clone(),
        Config {
            home: home.path().to_path_buf(),
        },
    )
}

async fn ok(d: &Daemon, session: &str, method: &str, params: Value) -> Value {
    d.call(session, method, params)
        .await
        .unwrap_or_else(|e| panic!("{method} failed: {e:?}"))
}

async fn refused(d: &Daemon, session: &str, method: &str, params: Value) -> RpcError {
    d.call(session, method, params)
        .await
        .expect_err("expected an error")
}

fn ids(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn fork_makes_devices_that_devices_lists_and_names_them_after_what_they_came_from() {
    let (d, _source, _home) = setup();
    let made = ok(&d, "s", "fork", json!({"device": "fake:1", "n": 3})).await;
    assert_eq!(made["of"], "fake:1");
    let forks = made["forks"].as_array().unwrap();
    assert_eq!(forks.len(), 3);
    assert_eq!(
        forks
            .iter()
            .map(|f| f["model"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["Fake (fork 1)", "Fake (fork 2)", "Fake (fork 3)"]
    );
    let on_the_list = ids(&ok(&d, "s", "devices", json!({})).await);
    assert_eq!(
        on_the_list,
        ["fake:1", "fake:fork1", "fake:fork2", "fake:fork3"]
    );
    let listed = ok(&d, "s", "fork_list", json!({})).await;
    assert_eq!(
        ids(&listed["forks"]),
        ["fake:fork1", "fake:fork2", "fake:fork3"]
    );
    assert_eq!(listed["forks"][0]["of"], "fake:1");
    assert_eq!(listed["forks"][0]["state"], "booted");
}

#[tokio::test]
async fn a_second_fork_of_the_same_device_goes_on_numbering() {
    let (d, _source, _home) = setup();
    ok(&d, "s", "fork", json!({"device": "fake:1", "n": 2})).await;
    let more = ok(&d, "s", "fork", json!({"device": "Fake", "n": 1})).await;
    assert_eq!(more["forks"][0]["model"], "Fake (fork 3)");
}

#[tokio::test]
async fn fork_without_a_device_forks_the_only_one_and_passes_stop_to_the_source() {
    let (d, source, _home) = setup();
    ok(&d, "s", "fork", json!({})).await;
    ok(&d, "s", "fork", json!({"device": "fake:1", "stop": true})).await;
    assert_eq!(*source.stops.lock().unwrap(), [false, true]);
}

#[tokio::test]
async fn stopping_a_device_another_session_holds_is_refused_before_anything_is_touched() {
    let (d, source, _home) = setup();
    ok(&d, "owner", "snapshot", json!({"device": "fake:1"})).await;
    let e = refused(
        &d,
        "other",
        "fork",
        json!({"device": "fake:1", "stop": true}),
    )
    .await;
    assert!(e.message.contains("owner"), "{}", e.message);
    assert!(source.stops.lock().unwrap().is_empty());
}

#[tokio::test]
async fn rm_removes_forks_and_nothing_else_and_all_leaves_the_device_list_as_it_was() {
    let (d, _source, _home) = setup();
    ok(&d, "s", "fork", json!({"device": "fake:1", "n": 3})).await;
    let e = refused(&d, "s", "fork_rm", json!({"ids": ["fake:1"]})).await;
    assert!(
        e.message.contains("fake:1") && e.message.contains("not a fork"),
        "{}",
        e.message
    );
    let one = ok(&d, "s", "fork_rm", json!({"ids": ["fake:fork2"]})).await;
    assert_eq!(one["removed"], json!(["fake:fork2"]));
    let all = ok(&d, "s", "fork_rm", json!({"all": true})).await;
    assert_eq!(all["removed"], json!(["fake:fork1", "fake:fork3"]));
    assert_eq!(ids(&ok(&d, "s", "devices", json!({})).await), ["fake:1"]);
    assert_eq!(
        ok(&d, "s", "fork_list", json!({})).await["forks"],
        json!([])
    );
}

#[tokio::test]
async fn a_fork_a_session_holds_is_not_removed() {
    let (d, source, _home) = setup();
    ok(&d, "s", "fork", json!({"device": "fake:1", "n": 1})).await;
    ok(&d, "worker", "snapshot", json!({"device": "fake:fork1"})).await;
    let e = refused(&d, "boss", "fork_rm", json!({"all": true})).await;
    assert!(
        e.message.contains("worker") && e.message.contains("fake:fork1"),
        "{}",
        e.message
    );
    assert!(
        source
            .devices
            .lock()
            .unwrap()
            .iter()
            .any(|(l, _)| l.id == "fake:fork1")
    );
    ok(&d, "worker", "release", json!({"device": "fake:fork1"})).await;
    ok(&d, "boss", "fork_rm", json!({"all": true})).await;
}

#[tokio::test]
async fn forks_are_remembered_by_the_next_daemon_and_one_deleted_by_hand_is_forgotten() {
    let (d, source, home) = setup();
    ok(&d, "s", "fork", json!({"device": "fake:1", "n": 2})).await;
    source
        .devices
        .lock()
        .unwrap()
        .retain(|(l, _)| l.id != "fake:fork1");
    let next = start(&source, &home);
    let listed = ok(&next, "s", "fork_list", json!({})).await;
    assert_eq!(ids(&listed["forks"]), ["fake:fork2"]);
}

#[tokio::test]
async fn a_source_that_cannot_fork_says_so_and_a_missing_device_is_named() {
    struct Plain;
    #[async_trait]
    impl DeviceSource for Plain {
        async fn list(&self) -> Result<Vec<Listed>, Error> {
            Ok(vec![listed("fake:p", "Phone").0])
        }
        async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
            Err(Error::DeviceGone { id: id.into() })
        }
    }
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(Plain),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    let e = refused(&d, "s", "fork", json!({"device": "fake:p"})).await;
    assert!(e.message.contains("cannot be forked"), "{}", e.message);
    let (d, _source, _home) = setup();
    let e = refused(&d, "s", "fork", json!({"device": "nothing"})).await;
    assert!(e.message.contains("nothing"), "{}", e.message);
}
