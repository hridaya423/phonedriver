use crate::fakes::tree;
use crate::replay::{run, served_from};
use crate::scenes::Phones;

use std::sync::Arc;

use phonedriver_core::device::Capabilities;
use phonedriver_core::env::EnvStep;
use phonedriver_core::sensor::{Link, SensorOp};
use phonedriver_core::testing::{Call, FakeDevice};

fn phone() -> Arc<FakeDevice> {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One"])]).lacking(Capabilities::FRAMES));
    fake.with_env(&[
        ("battery", Some("100:charged")),
        ("wifi", Some("on")),
        ("time", None),
    ]);
    fake
}

fn steps(dir: &std::path::Path, name: &str, text: &str) -> String {
    let line = format!(
        r#"{{"method":"wait","params":{{"condition":{{"appears":{{"role":null,"text":"{text}"}}}},"timeout_ms":300}},"summary":"w"}}"#
    );
    let path = dir.join(name);
    std::fs::write(&path, line + "\n").unwrap();
    path.to_str().unwrap().to_string()
}

fn networks(fake: &FakeDevice) -> Vec<SensorOp> {
    fake.calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::Sensor(op) => Some(op),
            _ => None,
        })
        .collect()
}

fn pinned(fake: &FakeDevice, key: &str) -> Vec<Option<String>> {
    fake.calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::Env(EnvStep::Put(values)) => {
                values.into_iter().find(|(k, _)| k == key).map(|(_, v)| v)
            }
            _ => None,
        })
        .collect()
}

/// Each cell puts the device on its network, battery, Wi-Fi and time, and puts every one back after it (D1143).
#[tokio::test(flavor = "multi_thread")]
async fn a_matrix_runs_each_network_battery_wifi_and_time_and_puts_each_back() {
    let fake = phone();
    let (home, socket) = served_from(Arc::new(Phones(vec![("fake:1", fake.clone())]))).await;
    let file = steps(home.path(), "one.steps", "One");
    let out = home.path().join("out");
    let (ok, said) = run(
        &home,
        &socket,
        &[
            "matrix",
            &file,
            "--network",
            "3g,lossy",
            "--battery",
            "15:unplugged",
            "--wifi",
            "off",
            "--time",
            "9:41",
            "--out",
            out.to_str().unwrap(),
        ],
    )
    .await;
    assert!(ok, "{said}");
    assert!(said.contains("2 passed, 0 failed"), "{said}");
    assert!(said.contains("2 network"), "{said}");
    assert_eq!(
        networks(&fake),
        [
            SensorOp::Network(Link::G3),
            SensorOp::NetworkClear,
            SensorOp::Network(Link::Lossy),
            SensorOp::NetworkClear,
        ],
        "{said}"
    );
    assert!(
        pinned(&fake, "battery").contains(&Some("15:unplugged".into())),
        "{:?}",
        fake.calls()
    );
    assert!(pinned(&fake, "wifi").contains(&Some("off".into())));
    assert!(pinned(&fake, "time").contains(&Some("09:41".into())));
    let held = fake.env_values().unwrap();
    assert_eq!(held["battery"].as_deref(), Some("100:charged"), "{said}");
    assert_eq!(held["wifi"].as_deref(), Some("on"), "{said}");
    assert_eq!(held["time"], None, "{said}");
}

/// A cell that fails still puts the network back, and `full` leaves the network alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_cell_still_puts_the_network_back_and_full_leaves_it_alone() {
    let fake = phone();
    let (home, socket) = served_from(Arc::new(Phones(vec![("fake:1", fake.clone())]))).await;
    let file = steps(home.path(), "never.steps", "Never");
    let out = home.path().join("out");
    let (ok, said) = run(
        &home,
        &socket,
        &[
            "matrix",
            &file,
            "--network",
            "full,offline,edge",
            "--out",
            out.to_str().unwrap(),
        ],
    )
    .await;
    assert!(!ok, "{said}");
    assert!(said.contains("0 passed, 3 failed"), "{said}");
    assert_eq!(
        networks(&fake),
        [
            SensorOp::Network(Link::Offline),
            SensorOp::NetworkClear,
            SensorOp::Network(Link::G2),
            SensorOp::NetworkClear,
        ],
        "{said}"
    );
}

/// Every value of every list is checked before the first cell runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_value_no_axis_takes_is_refused_before_any_cell_runs() {
    let fake = phone();
    let (home, socket) = served_from(Arc::new(Phones(vec![("fake:1", fake.clone())]))).await;
    let file = steps(home.path(), "one.steps", "One");
    for (flag, values, why) in [
        ("--network", "3g,5g", "\"5g\" is not a network"),
        ("--battery", "15,150", "battery=150"),
        ("--wifi", "on,maybe", "wifi=maybe"),
        ("--time", "9:41,25:99", "time=25:99"),
    ] {
        let (ok, said) = run(&home, &socket, &["matrix", &file, flag, values]).await;
        assert!(!ok, "{flag}: {said}");
        assert!(said.contains(why), "{flag}: {said}");
    }
    assert_eq!(fake.calls(), [], "no cell ran");
}
