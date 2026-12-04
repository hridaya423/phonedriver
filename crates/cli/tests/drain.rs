use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed, progress};
use phonedriver_core::device::Button;
use phonedriver_core::device::{Capabilities, Device, DeviceCore};
use phonedriver_core::drain::{Counted, Reading, WakeLock};
use phonedriver_core::error::Error;
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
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

fn screen() -> RawTree {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"Go","b":[0,100,360,160],"f":"vVe","a":["tap"]}]}"#;
    RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
}

fn setup(reads: bool) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let mut fake = FakeDevice::new(vec![screen()]).lacking(Capabilities::FRAMES);
    fake.install(&[("com.example", "Example")]);
    if reads {
        fake = fake.with_drain();
    }
    let fake = Arc::new(fake);
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(One(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    (d, fake, home)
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

fn reading(up_ms: u64, cpu_ms: u64, locks: &[(&str, u64)], emulator: bool) -> Reading {
    Reading {
        counted: Counted::User(10234),
        up_ms,
        wake_locks: locks
            .iter()
            .map(|(tag, held)| WakeLock {
                tag: (*tag).into(),
                held_ms: Some(*held),
            })
            .collect(),
        cpu_ms: Some(cpu_ms),
        power_mah: Some(up_ms as f64 / 1e6),
        on_battery_ms: None,
        emulator,
        ..Reading::default()
    }
}

async fn launched(d: &Daemon) {
    ok(
        d,
        "act",
        json!({"action": {"kind": "launch", "app": "com.example"}}),
    )
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_wake_lock_the_app_holds_in_the_background_is_named_and_the_app_comes_back() {
    let (d, fake, _home) = setup(true);
    launched(&d).await;
    fake.queue_drain(reading(1_000_000, 5_000, &[], true));
    fake.queue_drain(reading(1_010_300, 5_400, &[("jobs:drain", 10_000)], true));
    let r = ok(&d, "drain", json!({"idle_s": 10})).await;
    assert_eq!(
        r["line"],
        "com.example over 10 s in the background: wake lock \"jobs:drain\" held for 10 s, cpu 0.4 s, power estimate needs a phone",
        "{r}"
    );
    assert_eq!(r["wake_locks"][0]["tag"], "jobs:drain", "{r}");
    assert!(r["power_mah"].is_null(), "{r}");
    let calls = fake.calls();
    let home = calls
        .iter()
        .position(|c| matches!(c, Call::Button(Button::Home)))
        .expect("sent home");
    assert!(
        calls[home..]
            .iter()
            .any(|c| matches!(c, Call::Launch(a) if a.0 == "com.example")),
        "the app was brought back: {calls:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn an_app_with_no_wake_lock_says_so_and_a_baseline_brackets_a_run() {
    let (d, fake, _home) = setup(true);
    launched(&d).await;
    fake.queue_drain(reading(0, 1_000, &[], false));
    let begun = ok(&d, "drain", json!({"begin": true})).await;
    assert_eq!(begun["begun"], true, "{begun}");
    assert_eq!(begun["uid"], 10234, "{begun}");
    fake.queue_drain(reading(120_000, 1_100, &[], false));
    let r = ok(&d, "drain", json!({})).await;
    assert_eq!(
        r["line"],
        "com.example over 120 s since the baseline: no wake lock held, cpu 0.1 s, 0.12 mAh (0.06 mAh/min)",
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_baseline_of_a_device_that_counts_by_process_names_no_user_and_no_locks() {
    let (d, fake, _home) = setup(true);
    launched(&d).await;
    let read = |up_ms: u64, cpu_ms: u64| Reading {
        counted: Counted::Process(Some(41)),
        up_ms,
        cpu_ms: Some(cpu_ms),
        locks_unread: Some("this system has no wake locks"),
        power_unread: Some("no power figure is read"),
        emulator: true,
        ..Reading::default()
    };
    fake.queue_drain(read(0, 100));
    let begun = ok(&d, "drain", json!({"begin": true})).await;
    assert_eq!(begun["pid"], 41, "{begun}");
    assert!(begun.get("uid").is_none(), "{begun}");
    assert!(begun["wake_locks"].is_null(), "{begun}");
    fake.queue_drain(read(2_000, 1_600));
    let r = ok(&d, "drain", json!({})).await;
    assert_eq!(
        r["line"],
        "com.example over 2 s since the baseline: cpu 1.5 s, no power figure is read, this system has no wake locks",
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_device_that_reads_no_battery_counters_refuses_and_says_so() {
    let (d, _fake, _home) = setup(false);
    launched(&d).await;
    let e = err(&d, "drain", json!({"idle_s": 1})).await;
    assert!(e.message.contains("drain"), "{}", e.message);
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
async fn a_drain_stops_waiting_when_its_client_goes_away_and_brings_the_app_back() {
    let (d, fake, _home) = setup(true);
    launched(&d).await;
    fake.queue_drain(reading(0, 1_000, &[], true));
    fake.queue_drain(reading(600_000, 1_100, &[], true));
    let began = tokio::time::Instant::now();
    let e = progress::hung_up_by(
        Some(leaving(Duration::from_secs(3))),
        err(&d, "drain", json!({"idle_s": 600})),
    )
    .await;
    assert!(e.message.contains("the client went away"), "{e:?}");
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "{:?}",
        began.elapsed()
    );
    assert!(
        matches!(fake.calls().last(), Some(Call::Launch(a)) if a.0 == "com.example"),
        "{:?}",
        fake.calls()
    );
}
