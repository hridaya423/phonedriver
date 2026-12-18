use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{Capabilities, Device, DeviceCore};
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
    with_field(label, "Note", "vVeEF")
}

fn signing_in() -> RawTree {
    with_field("Save", "Password", "vVeEFP")
}

fn with_field(label: &str, field: &str, flags: &str) -> RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.Button","text":"{label}","b":[0,100,360,160],"f":"vVe","a":["tap"]}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"","desc":"{field}","b":[0,200,360,260],"f":"{flags}","a":["tap","set_text"]}}]}}"#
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
async fn a_secret_typed_in_the_session_does_not_come_back_through_a_url() {
    let (d, fake, _home) = setup(true);
    fake.set_tree(signing_in());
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
        json!(["POST (path left out) 401 in 80 ms", PATHS_NOTE]),
        "{typed}"
    );
    on_tap(
        &fake,
        vec![("GET", "/u/hunter22", Outcome::Status(403), 12)],
    );
    ok(&d, "act", tap(&[])).await;
    let r = ok(&d, "logs", json!({"net": true, "paths": true})).await;
    assert_eq!(
        r["requests"],
        json!([
            "POST /api/reset/•••/confirm?pw=… 401 in 80 ms",
            "GET /u/••• 403 in 12 ms"
        ]),
        "{r}"
    );
}

const PATHS_NOTE: &str = "paths left out: a password or code field was on screen; `logs` with `net` and `paths` shows them";

#[tokio::test(start_paused = true)]
async fn once_a_password_field_was_on_screen_request_paths_are_left_out_unless_asked() {
    let (d, fake, _home) = setup(true);
    let log = fake.request_log();
    let taps = std::sync::atomic::AtomicUsize::new(0);
    fake.on_gesture(move |_| {
        let n = taps.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (id, path) = [("a", "/api/cart"), ("b", "/login/typed-by-hand")][n.min(1)];
        log.began(id, "POST", &format!("https://shop.example{path}"), PAGE);
        log.ended(id, Outcome::Status(401), Duration::from_millis(80));
        Some(vec![if n == 0 { signing_in() } else { screen("Save") }])
    });
    ok(&d, "snapshot", json!({})).await;
    let r = ok(&d, "logs", json!({"net": true})).await;
    assert!(r.get("paths_left_out").is_none(), "{r}");

    let r = ok(&d, "act", tap(&[])).await;
    assert_eq!(
        r["net"],
        json!(["POST (path left out) 401 in 80 ms", PATHS_NOTE]),
        "{r}"
    );
    let r = ok(&d, "act", tap(&[])).await;
    assert!(!r.to_string().contains("typed-by-hand"), "{r}");

    let r = ok(&d, "logs", json!({"net": true})).await;
    assert_eq!(
        r["requests"],
        json!([
            "POST (path left out) 401 in 80 ms",
            "POST (path left out) 401 in 80 ms"
        ]),
        "{r}"
    );
    assert_eq!(r["paths_left_out"], true, "{r}");

    let r = ok(&d, "wait", json!({"condition": {"request": "/login"}})).await;
    assert_eq!(
        r["summary"], "POST (path left out: a password or code was on screen) 401 in 80 ms",
        "{r}"
    );
    let e = err(&d, "assert", json!({"that": "net-clean"})).await;
    assert!(e.message.contains("(path left out"), "{e:?}");
    assert!(!e.message.contains("typed-by-hand"), "{e:?}");

    let r = ok(&d, "logs", json!({"net": true, "paths": true})).await;
    assert_eq!(
        r["requests"],
        json!([
            "POST /api/cart 401 in 80 ms",
            "POST /login/typed-by-hand 401 in 80 ms"
        ]),
        "{r}"
    );
}
