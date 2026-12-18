use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use phonedriver::daemon::policy::Policy;
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Booted, Config, Daemon, DeviceSource, Listed, named};
use phonedriver_core::device::{Device, DeviceCore};
use phonedriver_core::error::{DeviceSummary, Error};
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::FakeDevice;
use serde_json::{Value, json};

fn screen() -> RawTree {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"One","b":[0,100,360,160],"f":"vVe","a":["tap"]}]}"#;
    RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
}

struct Bench {
    devices: Vec<(Listed, Arc<FakeDevice>)>,
    serials: HashMap<String, String>,
    connects: Mutex<Vec<String>>,
    reads: Mutex<Vec<String>>,
    off: Mutex<Vec<DeviceSummary>>,
    boots: Mutex<Vec<String>>,
    offs: Mutex<usize>,
}

impl Bench {
    fn new(ids: &[(&str, Option<&str>)]) -> Arc<Bench> {
        let mut devices = Vec::new();
        let mut serials = HashMap::new();
        for (id, serial) in ids {
            let fake = Arc::new(FakeDevice::new(vec![screen()]).with_id(id));
            devices.push((
                Listed {
                    id: id.to_string(),
                    model: "Pixel".into(),
                    os: None,
                    tier: "fake".into(),
                    capabilities: fake.info().capabilities,
                },
                fake,
            ));
            if let Some(s) = serial {
                serials.insert(id.to_string(), s.to_string());
            }
        }
        Arc::new(Bench {
            devices,
            serials,
            connects: Mutex::default(),
            reads: Mutex::default(),
            off: Mutex::default(),
            boots: Mutex::default(),
            offs: Mutex::default(),
        })
    }

    fn fake(&self, id: &str) -> Arc<FakeDevice> {
        self.devices
            .iter()
            .find(|(l, _)| l.id == id)
            .unwrap()
            .1
            .clone()
    }

    fn connects(&self) -> Vec<String> {
        self.connects.lock().unwrap().clone()
    }

    fn reads(&self) -> Vec<String> {
        self.reads.lock().unwrap().clone()
    }
}

#[async_trait]
impl DeviceSource for Bench {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(self.devices.iter().map(|(l, _)| l.clone()).collect())
    }

    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
        self.connects.lock().unwrap().push(id.to_string());
        self.devices
            .iter()
            .find(|(l, _)| l.id == id)
            .map(|(_, d)| d.clone() as Arc<dyn Device>)
            .ok_or(Error::DeviceGone { id: id.into() })
    }

    async fn off(&self) -> Vec<DeviceSummary> {
        *self.offs.lock().unwrap() += 1;
        self.off.lock().unwrap().clone()
    }

    async fn boot(&self, name: &str) -> Result<Option<Booted>, Error> {
        self.boots.lock().unwrap().push(name.to_string());
        let off = self.off.lock().unwrap();
        Ok(off
            .iter()
            .find(|d| named(name, &d.id, &d.model))
            .map(|d| Booted {
                device: d.clone(),
                already: false,
            }))
    }

    async fn hardware_serial(&self, id: &str) -> Result<Option<String>, Error> {
        self.reads.lock().unwrap().push(id.to_string());
        Ok(self.serials.get(id).cloned())
    }
}

fn daemon(source: Arc<Bench>, policy: Policy) -> (Arc<Daemon>, tempfile::TempDir) {
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::start(
        source,
        Config {
            home: home.path().to_path_buf(),
        },
        phonedriver::daemon::trace::TraceOptions::default(),
        Vec::new(),
        policy,
        None,
    );
    (d, home)
}

async fn ok(d: &Daemon, method: &str, params: Value) -> Value {
    d.call("default", method, params)
        .await
        .unwrap_or_else(|e| panic!("{method} failed: {e:?}"))
}

async fn err(d: &Daemon, method: &str, params: Value) -> RpcError {
    d.call("default", method, params)
        .await
        .expect_err("expected an error")
}

async fn listed(d: &Daemon) -> Vec<String> {
    ok(d, "devices", json!({}))
        .await
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap().to_string())
        .collect()
}

const TWO: [(&str, Option<&str>); 2] = [
    ("android:emulator-5554", None),
    ("android:emulator-5558", None),
];

#[tokio::test]
async fn an_allow_list_hides_every_device_it_does_not_name() {
    let bench = Bench::new(&TWO);
    let (d, _home) = daemon(
        bench.clone(),
        Policy::new("android:emulator-5554", "", None),
    );
    assert_eq!(listed(&d).await, vec!["android:emulator-5554"]);
    let hidden = ok(&d, "hidden", json!({})).await;
    assert_eq!(hidden["count"], 1);
    assert_eq!(hidden["ids"], json!(["android:emulator-5558"]));
}

#[tokio::test]
async fn a_deny_list_hides_the_device_it_names_and_the_daemon_never_connects_to_it() {
    let bench = Bench::new(&TWO);
    let (d, _home) = daemon(
        bench.clone(),
        Policy::new("", "android:emulator-5558", None),
    );
    assert_eq!(listed(&d).await, vec!["android:emulator-5554"]);
    let e = err(&d, "snapshot", json!({"device": "android:emulator-5558"})).await;
    assert_eq!(e.code, -32001, "{}", e.message);
    assert!(e.message.contains("emulator-5558"), "{}", e.message);
    let e = err(&d, "snapshot", json!({"device": "emulator-5558"})).await;
    assert_eq!(e.code, -32001);
    ok(&d, "snapshot", json!({})).await;
    assert_eq!(bench.connects(), vec!["android:emulator-5554"]);
    assert!(bench.reads().is_empty(), "an id rule needs no serial");
}

#[tokio::test]
async fn a_hardware_serial_rule_hides_the_same_phone_under_both_of_its_ids() {
    let bench = Bench::new(&[
        ("android:ZZ1", Some("ABC999")),
        ("android:192.168.1.20:5555", Some("ABC999")),
        ("android:OTHER", Some("XYZ111")),
    ]);
    let (d, _home) = daemon(bench.clone(), Policy::new("", "android:ABC999", None));
    assert_eq!(listed(&d).await, vec!["android:OTHER"]);
    for id in ["android:ZZ1", "android:192.168.1.20:5555", "ZZ1"] {
        let e = err(&d, "snapshot", json!({"device": id})).await;
        assert_eq!(e.code, -32001, "{id}: {}", e.message);
    }
    assert_eq!(bench.connects(), Vec::<String>::new());

    let (d, _home) = daemon(bench.clone(), Policy::new("ABC999", "", None));
    let mut shown = listed(&d).await;
    shown.sort();
    assert_eq!(shown, vec!["android:192.168.1.20:5555", "android:ZZ1"]);
}

#[tokio::test]
async fn force_does_not_get_a_command_through_to_a_hidden_device() {
    let bench = Bench::new(&TWO);
    let (d, _home) = daemon(
        bench.clone(),
        Policy::new("", "android:emulator-5558", None),
    );
    let e = err(
        &d,
        "shell",
        json!({"device": "android:emulator-5558", "command": "ls /sdcard", "force": true}),
    )
    .await;
    assert_eq!(e.code, -32001, "{}", e.message);
    assert!(bench.fake("android:emulator-5558").calls().is_empty());
    assert!(bench.connects().is_empty());
}

fn write(home: &Path, text: &str) -> Policy {
    let file = home.join("devices");
    std::fs::write(&file, text).unwrap();
    Policy::new("", "", Some(file))
}

#[tokio::test]
async fn a_file_that_cannot_be_read_hides_everything_and_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let bench = Bench::new(&TWO);
    let (d, _home) = daemon(
        bench.clone(),
        write(dir.path(), "deney android:emulator-5558\n"),
    );
    for method in ["devices", "snapshot", "hidden"] {
        let e = err(&d, method, json!({})).await;
        assert!(
            e.message.contains("line 1") && e.message.contains("hides every device"),
            "{method}: {}",
            e.message
        );
    }
    assert!(bench.connects().is_empty());
}

struct Broken;

#[async_trait]
impl DeviceSource for Broken {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Err(Error::Transport {
            detail: "xcrun is not installed".into(),
        })
    }
    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
        Err(Error::DeviceGone { id: id.into() })
    }
}

#[tokio::test]
async fn a_device_that_is_not_found_while_a_source_fails_names_no_hidden_device() {
    let bench = Bench::new(&[
        ("android:STAFF-PHONE-1", None),
        ("android:emulator-5554", None),
    ]);
    let sources = phonedriver::daemon::sources::Sources(vec![
        ("android:", bench.clone() as Arc<dyn DeviceSource>),
        ("sim:", Arc::new(Broken)),
    ]);
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::start(
        Arc::new(sources),
        Config {
            home: home.path().to_path_buf(),
        },
        phonedriver::daemon::trace::TraceOptions::default(),
        Vec::new(),
        Policy::new("", "android:STAFF-PHONE-1", None),
        None,
    );
    let e = err(&d, "snapshot", json!({"device": "nosuchdevice"})).await;
    assert!(e.message.contains("emulator-5554"), "{}", e.message);
    assert!(!e.to_json().to_string().contains("STAFF"), "{e:?}");
}
