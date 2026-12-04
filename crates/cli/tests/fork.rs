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
    boots: Mutex<std::collections::HashMap<String, String>>,
    unforked: Mutex<Vec<String>>,
    /// What a `fork --stop` would stop besides the device it copies.
    also_stops: Mutex<Vec<String>>,
    /// Forks running now, and the most that ever ran at once.
    forking: Mutex<(u32, u32)>,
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

    async fn fork_stops(&self, _id: &str) -> Result<Vec<String>, Error> {
        Ok(self.also_stops.lock().unwrap().clone())
    }

    async fn fork(&self, id: &str, names: &[String], stop: bool) -> Result<Forked, Error> {
        self.stops.lock().unwrap().push(stop);
        {
            let mut f = self.forking.lock().unwrap();
            f.0 += 1;
            f.1 = f.1.max(f.0);
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        self.forking.lock().unwrap().0 -= 1;
        if !self.devices.lock().unwrap().iter().any(|(l, _)| l.id == id) {
            return Err(Error::DeviceGone { id: id.into() });
        }
        let mut devices = Vec::new();
        let mut boot_ids = Vec::new();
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
            let boot = format!("boot-{n}");
            self.boots
                .lock()
                .unwrap()
                .insert(l.id.clone(), boot.clone());
            boot_ids.push(Some(boot));
            self.devices.lock().unwrap().push((l, fake));
        }
        Ok(Forked {
            devices,
            boot_ids,
            stopped: Vec::new(),
        })
    }

    async fn unfork(&self, id: &str) -> Result<(), Error> {
        self.unforked.lock().unwrap().push(id.into());
        self.devices.lock().unwrap().retain(|(l, _)| l.id != id);
        Ok(())
    }

    async fn boot_id(&self, id: &str) -> Result<Option<String>, Error> {
        Ok(self.boots.lock().unwrap().get(id).cloned())
    }
}

fn setup() -> (Arc<Daemon>, Arc<Source>, tempfile::TempDir) {
    let source = Arc::new(Source {
        devices: Mutex::new(vec![listed("fake:1", "Fake")]),
        stops: Mutex::default(),
        made: Mutex::default(),
        boots: Mutex::default(),
        unforked: Mutex::default(),
        also_stops: Mutex::default(),
        forking: Mutex::default(),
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
async fn stopping_for_a_copy_is_refused_when_another_emulator_it_would_stop_is_held() {
    let (d, source, _home) = setup();
    source
        .devices
        .lock()
        .unwrap()
        .push(listed("fake:2", "Fake"));
    *source.also_stops.lock().unwrap() = vec!["fake:2".into()];
    ok(&d, "owner", "snapshot", json!({"device": "fake:2"})).await;
    let e = refused(
        &d,
        "other",
        "fork",
        json!({"device": "fake:1", "stop": true}),
    )
    .await;
    assert!(
        e.message.contains("fake:2") && e.message.contains("owner"),
        "{}",
        e.message
    );
    assert!(source.stops.lock().unwrap().is_empty());
}

#[tokio::test]
async fn forks_asked_for_at_once_run_one_after_the_other() {
    let (d, source, _home) = setup();
    let calls: Vec<_> = (0..3)
        .map(|i| {
            let d = d.clone();
            tokio::spawn(async move {
                ok(
                    &d,
                    &format!("s{i}"),
                    "fork",
                    json!({"device": "fake:1", "stop": true}),
                )
                .await
            })
        })
        .collect();
    for call in calls {
        call.await.unwrap();
    }
    assert_eq!(source.stops.lock().unwrap().len(), 3);
    assert_eq!(source.forking.lock().unwrap().1, 1, "two forks ran at once");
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

/// An emulator's id is its port, and an emulator started later on the port of a fork that stopped takes that id: the
/// fork's record no longer names it. `fork rm` and `fork list` forget the record and stop nothing (decision D1140).
#[tokio::test]
async fn a_fork_record_whose_id_another_boot_took_is_forgotten_and_nothing_is_stopped() {
    let (d, source, _home) = setup();
    ok(&d, "s", "fork", json!({"device": "fake:1", "n": 2})).await;
    source
        .boots
        .lock()
        .unwrap()
        .insert("fake:fork1".into(), "someone-else".into());
    let out = ok(&d, "s", "fork_rm", json!({"ids": ["fake:fork1"]})).await;
    assert_eq!(out["removed"], json!([]), "{out}");
    assert_eq!(out["forgotten"], json!(["fake:fork1"]), "{out}");
    assert!(
        source.unforked.lock().unwrap().is_empty(),
        "nothing stopped"
    );
    assert!(
        ids(&ok(&d, "s", "devices", json!({})).await).contains(&"fake:fork1".to_string()),
        "the device on that id still runs"
    );
    source
        .boots
        .lock()
        .unwrap()
        .insert("fake:fork2".into(), "another".into());
    assert_eq!(
        ok(&d, "s", "fork_list", json!({})).await["forks"],
        json!([])
    );
    let e = refused(&d, "s", "fork_rm", json!({"ids": ["fake:fork2"]})).await;
    assert!(e.message.contains("not a fork"), "{}", e.message);
    assert!(
        source.unforked.lock().unwrap().is_empty(),
        "nothing stopped"
    );
}

/// Forks made at once by two requests are both remembered: neither writes back the file it read before the other's
/// fork finished.
#[tokio::test(flavor = "multi_thread")]
async fn forks_made_at_once_are_all_remembered() {
    let (d, _source, _home) = setup();
    let (a, b) = tokio::join!(
        d.call("s", "fork", json!({"device": "fake:1", "n": 2})),
        d.call("t", "fork", json!({"device": "fake:1", "n": 3}))
    );
    a.unwrap();
    b.unwrap();
    let listed = ok(&d, "s", "fork_list", json!({})).await;
    assert_eq!(listed["forks"].as_array().unwrap().len(), 5, "{listed}");
}

/// A `forks.json` that cannot be read is said, with its path, and left as it was: read as empty, the next fork would
/// write over it and every running fork in it would be forgotten (decision D1163).
#[tokio::test]
async fn a_corrupt_forks_file_is_named_and_never_written_over() {
    let (d, source, home) = setup();
    let file = home.path().join("forks.json");
    std::fs::write(&file, "[{\"id\": \"fake:fork1\", \"of\": ").unwrap();
    for (method, params) in [
        ("fork", json!({"device": "fake:1"})),
        ("fork_list", json!({})),
        ("fork_rm", json!({"all": true})),
    ] {
        let e = refused(&d, "s", method, params).await;
        assert!(
            e.message.contains(&file.display().to_string()),
            "{method}: {}",
            e.message
        );
    }
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "[{\"id\": \"fake:fork1\", \"of\": "
    );
    assert_eq!(*source.made.lock().unwrap(), 0, "nothing was forked");
}
