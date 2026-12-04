use crate::fakes::tree;
use crate::replay::{run, served_from};
use crate::scenes::Phones;

use std::sync::Arc;

use phonedriver::client::Client;
use phonedriver_core::device::Capabilities;
use phonedriver_core::env::EnvStep;
use phonedriver_core::error::{Error, Op};
use phonedriver_core::sensor::{Link, SensorOp};
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::json;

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
            SensorOp::NetworkClear,
            SensorOp::Network(Link::G3),
            SensorOp::NetworkClear,
            SensorOp::Network(Link::Lossy),
            SensorOp::NetworkClear,
        ],
        "the device is checked once with full before the first run: {said}"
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

/// A cell that fails still puts the network back, and `full` puts a device a run left shaped back on its own network
/// before its run.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_cell_still_puts_the_network_back_and_full_clears_it_first() {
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
            SensorOp::NetworkClear,
            SensorOp::NetworkClear,
            SensorOp::Network(Link::Offline),
            SensorOp::NetworkClear,
            SensorOp::Network(Link::G2),
            SensorOp::NetworkClear,
        ],
        "{said}"
    );
}

/// A device whose network cannot be shaped is refused before the first run, not once per run.
#[tokio::test(flavor = "multi_thread")]
async fn a_network_matrix_on_a_device_that_cannot_shape_it_is_refused_before_any_run() {
    let fake = phone();
    fake.fail_sensors(vec![Some(Error::Unsupported {
        op: Op::Network,
        reason: "a phone's network is its own",
    })]);
    let (home, socket) = served_from(Arc::new(Phones(vec![("fake:1", fake.clone())]))).await;
    let file = steps(home.path(), "one.steps", "One");
    let (ok, said) = run(&home, &socket, &["matrix", &file, "--network", "3g,lte"]).await;
    assert!(!ok, "{said}");
    assert!(
        said.contains("no run started") && said.contains("a phone's network is its own"),
        "{said}"
    );
    assert_eq!(networks(&fake), [SensorOp::NetworkClear], "{said}");
}

/// Among the devices of `--on`, one whose network cannot be shaped is named and takes no run, and the others do every
/// run (decision D1179).
#[tokio::test(flavor = "multi_thread")]
async fn a_device_of_on_that_cannot_shape_the_network_costs_only_its_own_runs() {
    let (shaped, fixed) = (phone(), phone());
    fixed.fail_sensors(vec![Some(Error::Unsupported {
        op: Op::Network,
        reason: "a phone's network is its own",
    })]);
    let (home, socket) = served_from(Arc::new(Phones(vec![
        ("fake:1", shaped.clone()),
        ("fake:2", fixed.clone()),
    ])))
    .await;
    let file = steps(home.path(), "one.steps", "One");
    let out = home.path().join("out");
    let (ok, said) = run(
        &home,
        &socket,
        &[
            "matrix",
            &file,
            "--network",
            "3g,lte",
            "--on",
            "fake:2,fake:1",
            "--out",
            out.to_str().unwrap(),
        ],
    )
    .await;
    assert!(!ok, "{said}");
    assert!(said.contains("2 passed, 0 failed"), "{said}");
    assert!(
        said.contains("fake:2 took no run: ") && said.contains("a phone's network is its own"),
        "{said}"
    );
    assert_eq!(networks(&fixed), [SensorOp::NetworkClear], "{said}");
}

/// A network that was not set and then not put back says both, so the person knows the device may still be shaped.
#[tokio::test(flavor = "multi_thread")]
async fn a_set_that_failed_and_a_clear_that_failed_are_both_said() {
    let fake = phone();
    let refused = |why: &str| Some(Error::Refused { detail: why.into() });
    fake.fail_sensors(vec![
        None,
        refused("the console hung up"),
        refused("the console is gone"),
    ]);
    let (home, socket) = served_from(Arc::new(Phones(vec![("fake:1", fake.clone())]))).await;
    let file = steps(home.path(), "one.steps", "One");
    let (ok, said) = run(&home, &socket, &["matrix", &file, "--network", "3g"]).await;
    assert!(!ok, "{said}");
    assert!(
        said.contains("the network 3g was not set")
            && said.contains("the console hung up")
            && said.contains("the network was not put back")
            && said.contains("the console is gone"),
        "{said}"
    );
}

/// A matrix stopped in the middle of a run (Ctrl-C, a closed terminal) leaves no device shaped: the daemon puts the
/// network back when the connection that set it for a run closes, and leaves a network set by hand (decision D1143).
#[tokio::test(flavor = "multi_thread")]
async fn a_network_set_for_a_run_is_put_back_when_its_connection_closes() {
    let fake = phone();
    let (_home, socket) = served_from(Arc::new(Phones(vec![("fake:1", fake.clone())]))).await;
    let mut by_hand = Client::connect_to(&socket, "run").await.unwrap();
    by_hand
        .call("network", json!({"profile": "2g", "device": "fake:1"}))
        .await
        .unwrap();
    drop(by_hand);
    let mut run = Client::connect_to(&socket, "run").await.unwrap();
    run.call(
        "network",
        json!({"profile": "lossy", "scoped": true, "device": "fake:1"}),
    )
    .await
    .unwrap();
    assert_eq!(
        networks(&fake),
        [SensorOp::Network(Link::G2), SensorOp::Network(Link::Lossy)]
    );
    drop(run);
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while networks(&fake).len() < 3 && std::time::Instant::now() < until {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(
        networks(&fake),
        [
            SensorOp::Network(Link::G2),
            SensorOp::Network(Link::Lossy),
            SensorOp::NetworkClear
        ]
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

/// A phone listed beside the others that cannot be connected to.
struct OneDead(Phones);

#[async_trait::async_trait]
impl phonedriver::daemon::DeviceSource for OneDead {
    async fn list(&self) -> Result<Vec<phonedriver::daemon::Listed>, Error> {
        self.0.list().await
    }
    async fn connect(&self, id: &str) -> Result<Arc<dyn phonedriver_core::device::Device>, Error> {
        if id == "fake:2" {
            return Err(Error::Transport {
                detail: "fake:2 does not answer".into(),
            });
        }
        self.0.connect(id).await
    }
}

/// A device of `--on` that cannot be connected to is named, takes no run, and the runs of the others are still done
/// and reported (decision D1179).
#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_cannot_be_connected_to_loses_no_run_of_the_others() {
    let (alive, dead) = (phone(), phone());
    let (home, socket) = served_from(Arc::new(OneDead(Phones(vec![
        ("fake:1", alive.clone()),
        ("fake:2", dead),
    ]))))
    .await;
    let file = steps(home.path(), "one.steps", "One");
    let out = home.path().join("out");
    let (ok, said) = run(
        &home,
        &socket,
        &[
            "matrix",
            &file,
            "--battery",
            "15:unplugged,50:unplugged,80:unplugged",
            "--on",
            "fake:2,fake:1",
            "--out",
            out.to_str().unwrap(),
        ],
    )
    .await;
    assert!(!ok, "{said}");
    assert!(said.contains("3 passed, 0 failed"), "{said}");
    assert!(
        said.contains("fake:2 took no run: ") && said.contains("does not answer"),
        "{said}"
    );
    assert!(
        pinned(&alive, "battery").iter().flatten().count() >= 3,
        "{said}"
    );
}

/// The devices of `--on` take runs from one queue, so a fast one does not wait for a slow one (decision D1179).
#[tokio::test(flavor = "multi_thread")]
async fn a_fast_device_of_a_matrix_takes_the_runs_a_slow_one_has_not_started() {
    let (slow, fast) = (phone(), phone());
    slow.stall_trees(std::time::Duration::from_millis(900));
    let (home, socket) = served_from(Arc::new(Phones(vec![
        ("fake:1", slow.clone()),
        ("fake:2", fast.clone()),
    ])))
    .await;
    let file = steps(home.path(), "one.steps", "One");
    let out = home.path().join("out");
    let (ok, said) = run(
        &home,
        &socket,
        &[
            "--json",
            "matrix",
            &file,
            "--battery",
            "10:unplugged,20:unplugged,30:unplugged,40:unplugged,50:unplugged,60:unplugged",
            "--on",
            "fake:1,fake:2",
            "--out",
            out.to_str().unwrap(),
        ],
    )
    .await;
    assert!(ok, "{said}");
    let levels = |fake: &FakeDevice| {
        let mut all: Vec<String> = pinned(fake, "battery").into_iter().flatten().collect();
        all.retain(|v| v.ends_with(":unplugged"));
        all.len()
    };
    assert!(
        levels(&fast) >= 4 && levels(&slow) <= 2,
        "fast took {}, slow {}: {said}",
        levels(&fast),
        levels(&slow)
    );
}
