use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{Capabilities, Device};
use phonedriver_core::error::Error;
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
use phonedriver_core::requests::Outcome;
use phonedriver_core::testing::FakeDevice;
use serde_json::{Value, json};

const PAGE: &str = "https://shop.example/cart";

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

fn screen(label: &str) -> RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.Button","text":"{label}","b":[0,100,360,160],"f":"vVe","a":["tap"]}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"","desc":"Password","b":[0,200,360,260],"f":"vVeEFP","a":["tap","set_text"]}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn setup(seen: bool) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let mut fake = FakeDevice::new(vec![screen("Save")]).lacking(Capabilities::FRAMES);
    if seen {
        fake = fake.with_requests();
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

fn on_tap(fake: &FakeDevice, made: Vec<(&'static str, &'static str, Outcome, u64)>) {
    let log = fake.request_log();
    let n = std::sync::atomic::AtomicUsize::new(0);
    fake.on_gesture(move |_| {
        for (method, path, outcome, ms) in &made {
            let id = n
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                .to_string();
            log.began(&id, method, &format!("https://shop.example{path}"), PAGE);
            if *outcome != Outcome::Running {
                log.ended(&id, *outcome, Duration::from_millis(*ms));
            }
        }
        None
    });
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

fn tap(expect: &[&str]) -> Value {
    json!({"action": {"kind": "tap", "target": {"text": "Save"}}, "expect": expect})
}

#[tokio::test(start_paused = true)]
async fn the_request_a_tap_made_that_failed_is_named_in_the_taps_reply() {
    let (d, fake, _home) = setup(true);
    on_tap(
        &fake,
        vec![
            ("GET", "/api/cart", Outcome::Status(200), 40),
            (
                "POST",
                "/api/checkout?card=4111111111111111",
                Outcome::Status(422),
                310,
            ),
        ],
    );
    ok(&d, "snapshot", json!({})).await;
    let r = ok(&d, "act", tap(&[])).await;
    assert_eq!(
        r["net"],
        json!(["POST /api/checkout?card=… 422 in 310 ms"]),
        "{r}"
    );
    assert!(!r.to_string().contains("4111"), "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_tap_whose_requests_all_answered_and_a_device_that_sees_none_add_nothing() {
    let (d, fake, _home) = setup(true);
    on_tap(&fake, vec![("GET", "/api/cart", Outcome::Status(200), 40)]);
    ok(&d, "snapshot", json!({})).await;
    let r = ok(&d, "act", tap(&[])).await;
    assert!(r.get("net").is_none(), "{r}");

    let (d, _fake, _home) = setup(false);
    ok(&d, "snapshot", json!({})).await;
    let r = ok(&d, "act", tap(&["net"])).await;
    assert!(r.get("net").is_none(), "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_request_still_running_when_the_tap_settled_is_named_and_one_from_before_is_not() {
    let (d, fake, _home) = setup(true);
    fake.request_log()
        .began("old", "POST", "https://shop.example/api/old", PAGE);
    on_tap(&fake, vec![("POST", "/api/slow", Outcome::Running, 0)]);
    ok(&d, "snapshot", json!({})).await;
    let r = ok(&d, "act", tap(&[])).await;
    let net = r["net"].as_array().unwrap();
    assert_eq!(net.len(), 1, "{r}");
    assert!(
        net[0]
            .as_str()
            .unwrap()
            .starts_with("POST /api/slow still running after "),
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn failures_come_first_three_at_most_then_a_count() {
    let (d, fake, _home) = setup(true);
    on_tap(
        &fake,
        vec![
            ("GET", "/slow", Outcome::Running, 0),
            ("GET", "/a", Outcome::Status(500), 10),
            ("GET", "/b", Outcome::Failed, 20),
            ("GET", "/c", Outcome::Status(404), 30),
            ("GET", "/d", Outcome::Status(503), 40),
        ],
    );
    ok(&d, "snapshot", json!({})).await;
    let r = ok(&d, "act", tap(&[])).await;
    assert_eq!(
        r["net"],
        json!([
            "GET /a 500 in 10 ms",
            "GET /b failed in 20 ms",
            "GET /c 404 in 30 ms",
            "+2 more"
        ]),
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn the_net_order_names_every_request_the_slowest_first_for_a_call_or_the_session() {
    let (d, fake, _home) = setup(true);
    on_tap(
        &fake,
        vec![
            ("GET", "/api/cart", Outcome::Status(200), 40),
            ("GET", "/api/user", Outcome::Status(200), 96),
        ],
    );
    ok(&d, "snapshot", json!({})).await;
    let r = ok(&d, "act", tap(&["net"])).await;
    assert_eq!(
        r["net"],
        json!(["GET /api/user 200 in 96 ms", "GET /api/cart 200 in 40 ms"]),
        "{r}"
    );
    ok(&d, "expect", json!({"set": ["net"]})).await;
    let r = ok(&d, "act", tap(&[])).await;
    assert_eq!(r["net"].as_array().map(Vec::len), Some(2), "{r}");
    let r = ok(
        &d,
        "batch",
        json!({"steps": [{"kind": "tap", "target": {"text": "Save"}}]}),
    )
    .await;
    assert_eq!(r["net"].as_array().map(Vec::len), Some(2), "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_secret_typed_in_the_session_does_not_come_back_through_a_url() {
    let (d, fake, _home) = setup(true);
    let log = fake.request_log();
    fake.on_text(move |_| {
        log.began(
            "1",
            "POST",
            "https://shop.example/api/reset/hunter22/confirm?pw=hunter22",
            PAGE,
        );
        log.ended("1", Outcome::Status(401), Duration::from_millis(80));
        None
    });
    ok(&d, "snapshot", json!({})).await;
    let typed = ok(
        &d,
        "act",
        json!({"action": {"kind": "type", "text": "hunter22", "into": {"text": "Password"}, "secret": true}}),
    )
    .await;
    assert_eq!(
        typed["net"],
        json!(["POST /api/reset/•••/confirm?pw=… 401 in 80 ms"]),
        "{typed}"
    );
    on_tap(
        &fake,
        vec![("GET", "/u/hunter22", Outcome::Status(403), 12)],
    );
    let r = ok(&d, "act", tap(&[])).await;
    assert_eq!(r["net"], json!(["GET /u/••• 403 in 12 ms"]), "{r}");
}

#[tokio::test(start_paused = true)]
async fn wait_request_answers_with_a_request_that_finished_since_the_last_action_or_one_that_finishes_later()
 {
    let (d, fake, _home) = setup(true);
    on_tap(
        &fake,
        vec![
            ("GET", "/api/orders", Outcome::Status(200), 96),
            ("POST", "/api/later", Outcome::Running, 0),
        ],
    );
    ok(&d, "snapshot", json!({})).await;
    ok(&d, "act", tap(&[])).await;
    let r = ok(&d, "wait", json!({"condition": {"request": "/api/orders"}})).await;
    assert_eq!(r["summary"], "GET /api/orders 200 in 96 ms", "{r}");

    let log = fake.request_log();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(700)).await;
        log.ended("1", Outcome::Status(201), Duration::from_millis(900));
    });
    let r = ok(&d, "wait", json!({"condition": {"request": "later"}})).await;
    assert_eq!(r["summary"], "POST /api/later 201 in 900 ms", "{r}");

    let e = err(
        &d,
        "wait",
        json!({"condition": {"request": "/never"}, "timeout_ms": 1000}),
    )
    .await;
    assert!(
        e.message.contains(
            "a request to \"/never\" to finish; 2 other requests were seen since the last action"
        ),
        "{e:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn wait_request_on_a_device_that_sees_no_requests_says_so() {
    let (d, _fake, _home) = setup(false);
    ok(&d, "snapshot", json!({})).await;
    let e = err(&d, "wait", json!({"condition": {"request": "/api"}})).await;
    assert!(e.message.contains("requests cannot be seen"), "{e:?}");
}

#[tokio::test(start_paused = true)]
async fn logs_net_lists_the_sessions_requests_newest_last_and_failed_keeps_the_failures() {
    let (d, fake, _home) = setup(true);
    fake.request_log()
        .began("before", "GET", "https://shop.example/api/before", PAGE);
    tokio::time::sleep(Duration::from_millis(10)).await;
    ok(&d, "snapshot", json!({})).await;
    on_tap(
        &fake,
        vec![
            ("GET", "/api/cart", Outcome::Status(200), 40),
            ("POST", "/api/checkout?card=4111", Outcome::Status(422), 310),
        ],
    );
    ok(&d, "act", tap(&[])).await;
    let r = ok(&d, "logs", json!({"net": true})).await;
    assert_eq!(
        r["requests"],
        json!([
            "GET /api/cart 200 in 40 ms",
            "POST /api/checkout?card=… 422 in 310 ms"
        ]),
        "{r}"
    );
    let r = ok(&d, "logs", json!({"net": true, "failed": true, "head": 1})).await;
    assert_eq!(
        r["requests"],
        json!(["POST /api/checkout?card=… 422 in 310 ms"]),
        "{r}"
    );
    let (d, _fake, _home) = setup(false);
    let e = err(&d, "logs", json!({"net": true})).await;
    assert!(e.message.contains("requests cannot be seen"), "{e:?}");
}
