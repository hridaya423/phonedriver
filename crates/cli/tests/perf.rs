use std::sync::Arc;

use async_trait::async_trait;
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{AppId, Capabilities, Device, DeviceCore};
use phonedriver_core::error::Error;
use phonedriver_core::geometry::Scale;
use phonedriver_core::perf::{Reading, Sample};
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
        {"p":0,"w":1,"cls":"android.widget.Button","text":"Jank","b":[0,100,360,160],"f":"vVe","a":["tap"]}]}"#;
    RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
}

fn setup(sees: bool) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let mut fake = FakeDevice::new(vec![screen()]).lacking(Capabilities::FRAMES);
    fake.install(&[("com.example", "Example")]);
    if sees {
        fake = fake.with_perf();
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

fn reading(frames: u32, janky: u32, worst_ms: u32, memory_mb: u64) -> Reading {
    Reading {
        frames,
        janky,
        worst_ms,
        memory_kb: Some(memory_mb * 1024),
        slow_ui: janky,
        emulator: true,
        stall_ms: None,
        frames_unread: None,
        ..Reading::default()
    }
}

fn queue(fake: &FakeDevice, before: Reading, after: Reading) {
    fake.queue_perf(before);
    fake.queue_perf(after);
}

fn tap(expect: &[&str]) -> Value {
    json!({"action": {"kind": "tap", "target": {"text": "Jank"}}, "expect": expect})
}

async fn on_screen(d: &Daemon) {
    ok(
        d,
        "act",
        json!({"action": {"kind": "launch", "app": "com.example"}}),
    )
    .await;
    ok(d, "snapshot", json!({})).await;
}

fn reads(fake: &FakeDevice) -> usize {
    fake.calls()
        .iter()
        .filter(|c| matches!(c, Call::Perf(..)))
        .count()
}

#[tokio::test(start_paused = true)]
async fn a_janky_tap_under_the_perf_order_carries_the_numbers_and_one_line() {
    let (d, fake, _home) = setup(true);
    on_screen(&d).await;
    queue(&fake, reading(0, 0, 0, 112), reading(31, 22, 83, 131));
    let r = ok(&d, "act", tap(&["perf"])).await;
    assert_eq!(
        r["perf"]["line"],
        "31 frames, 22 janky, 22 slow ui, worst 83 ms, memory 112 to 131 MB (+19)",
        "{r}"
    );
    let s = Sample::from_reply(&r).expect("a sample");
    assert_eq!(
        (
            s.frames,
            s.janky,
            s.worst_ms,
            s.mem_before_mb,
            s.mem_after_mb
        ),
        (31, 22, 83, Some(112), Some(131))
    );
    assert!(!s.named, "{r}");
    assert!(
        fake.calls()
            .contains(&Call::Perf(AppId("com.example".into()), true)),
        "the frame counters were reset before the tap"
    );
}

#[tokio::test(start_paused = true)]
async fn a_smooth_tap_prints_no_line_and_a_call_without_the_order_reads_nothing() {
    let (d, fake, _home) = setup(true);
    on_screen(&d).await;
    queue(&fake, reading(0, 0, 0, 112), reading(12, 0, 16, 113));
    let r = ok(&d, "act", tap(&["perf"])).await;
    assert_eq!(r["perf"]["notable"], false, "{r}");
    assert_eq!(r["perf"]["frames"], 12, "{r}");
    let before = reads(&fake);
    assert_eq!(before, 2);
    let r = ok(&d, "act", tap(&[])).await;
    assert!(r.get("perf").is_none(), "{r}");
    assert_eq!(reads(&fake), before, "no order, no read");
}

#[tokio::test(start_paused = true)]
async fn the_session_order_reaches_a_batch_and_the_perf_verb_sums_the_session_up() {
    let (d, fake, _home) = setup(true);
    on_screen(&d).await;
    ok(&d, "expect", json!({"set": ["perf"]})).await;
    queue(&fake, reading(0, 0, 0, 100), reading(12, 0, 16, 101));
    ok(&d, "act", tap(&[])).await;
    queue(&fake, reading(0, 0, 0, 101), reading(25, 20, 90, 123));
    let r = ok(
        &d,
        "batch",
        json!({"steps": [{"kind": "tap", "target": {"text": "Jank"}}]}),
    )
    .await;
    assert_eq!(r["perf"]["worst_ms"], 90, "{r}");
    let sum = ok(&d, "perf", json!({})).await;
    assert_eq!(sum["measured"], 2, "{sum}");
    assert_eq!(sum["notable"].as_array().map(Vec::len), Some(1), "{sum}");
    assert_eq!(sum["worst_ms"], 90, "{sum}");
    assert_eq!(sum["mem_first_mb"], 100, "{sum}");
    assert_eq!(sum["mem_last_mb"], 123, "{sum}");
}

#[tokio::test(start_paused = true)]
async fn a_launch_measures_the_app_it_launches() {
    let (d, fake, _home) = setup(true);
    queue(&fake, reading(0, 0, 0, 0), reading(40, 12, 120, 150));
    let r = ok(
        &d,
        "act",
        json!({"action": {"kind": "launch", "app": "com.example"}, "expect": ["perf"]}),
    )
    .await;
    assert_eq!(r["perf"]["app"], "com.example", "{r}");
    assert!(
        fake.calls()
            .contains(&Call::Perf(AppId("com.example".into()), true)),
        "the launched app was the one reset"
    );
}

#[tokio::test(start_paused = true)]
async fn a_device_that_reads_no_performance_refuses_the_order_and_says_so() {
    let (d, _fake, _home) = setup(false);
    on_screen(&d).await;
    let e = err(&d, "act", tap(&["perf"])).await;
    assert!(e.message.contains("perf"), "{}", e.message);
    let e = err(&d, "perf", json!({})).await;
    assert!(e.message.contains("perf"), "{}", e.message);
}

#[tokio::test(start_paused = true)]
async fn the_summary_says_when_nothing_was_measured() {
    let (d, _fake, _home) = setup(true);
    on_screen(&d).await;
    let sum = ok(&d, "perf", json!({})).await;
    assert_eq!(sum["measured"], 0, "{sum}");
}

#[tokio::test(start_paused = true)]
async fn a_device_that_reads_memory_and_no_frames_measures_and_the_summary_says_why() {
    let (d, fake, _home) = setup(true);
    on_screen(&d).await;
    let only = |mb: u64| Reading {
        memory_kb: Some(mb * 1024),
        emulator: true,
        frames_unread: Some("this device keeps no frame times per app"),
        ..Reading::default()
    };
    queue(&fake, only(40), only(66));
    let r = ok(&d, "act", tap(&["perf"])).await;
    assert_eq!(
        r["perf"]["line"], "memory 40 to 66 MB (+26), frame times not read",
        "{r}"
    );
    assert!(r["perf"].get("janky").is_none(), "{r}");
    let sum = ok(&d, "perf", json!({})).await;
    assert_eq!(
        sum["frames_unread"], "this device keeps no frame times per app",
        "{sum}"
    );
    assert_eq!(sum["measured"], 1, "{sum}");
}

#[tokio::test(start_paused = true)]
async fn a_phone_is_judged_too_and_its_quiet_action_is_not_notable() {
    let (d, fake, _home) = setup(true);
    on_screen(&d).await;
    let phone = |r: Reading| Reading {
        emulator: false,
        ..r
    };
    queue(
        &fake,
        phone(reading(0, 0, 0, 160)),
        phone(reading(53, 1, 36, 160)),
    );
    let r = ok(&d, "act", tap(&["perf"])).await;
    assert_eq!(r["perf"]["notable"], false, "{r}");
    queue(
        &fake,
        phone(reading(0, 0, 0, 160)),
        phone(reading(64, 19, 90, 162)),
    );
    let r = ok(&d, "act", tap(&["perf"])).await;
    assert_eq!(r["perf"]["notable"], true, "{r}");
    let sum = ok(&d, "perf", json!({})).await;
    assert_eq!(sum["notable"].as_array().map(Vec::len), Some(1), "{sum}");
}
