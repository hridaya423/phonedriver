use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed, progress};
use phonedriver_core::device::{Capabilities, Device, DeviceCore};
use phonedriver_core::error::Error;
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
use phonedriver_core::routes::{Component, Exported, Link, Path, Routes};
use phonedriver_core::testing::FakeDevice;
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
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}]}"#;
    RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
}

fn link(host: &str) -> Link {
    Link {
        scheme: "com.example".into(),
        host: Some(host.into()),
        path: Path::Any,
        activity: ".Main".into(),
    }
}

fn setup(routes: bool) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let mut fake = FakeDevice::new(vec![screen()]).lacking(Capabilities::FRAMES);
    fake.install(&[("com.example", "Example")]);
    if routes {
        fake = fake.with_routes(Routes {
            links: vec![link("tab"), link("product")],
            exported: vec![Exported {
                component: Component::Activity,
                name: "com.example/.Main".into(),
                answers: vec!["android.intent.action.MAIN".into()],
            }],
        });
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

#[tokio::test(start_paused = true)]
async fn the_links_are_listed_as_addresses_open_takes_with_the_screen_that_answers() {
    let (d, _fake, _home) = setup(true);
    let r = ok(&d, "routes", json!({"app": "com.example"})).await;
    assert_eq!(r["links"][0]["address"], "com.example://tab/*", "{r}");
    assert_eq!(r["links"][1]["address"], "com.example://product/*", "{r}");
    assert_eq!(
        r["entries"][0]["answers"][0], "android.intent.action.MAIN",
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_crash_is_tied_to_the_one_input_that_caused_it_and_the_app_is_started_again() {
    let (d, fake, _home) = setup(true);
    fake.set_running(&["com.example"]);
    fake.on_open(|url| {
        let crashes = url.starts_with("com.example://product/")
            && (url.ends_with("/abc") || url == "com.example://product/");
        crashes.then(|| {
            "java.lang.NumberFormatException: For input string: \"abc\"\n\tat Main.product"
                .to_string()
        })
    });
    let r = ok(&d, "routes", json!({"app": "com.example", "fuzz": true})).await;
    let crashes: Vec<&str> = r["crashes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(
        crashes,
        [
            "crash com.example://product/: java.lang.NumberFormatException: For input string: \"abc\" (+1 more inputs, same exception)"
        ],
        "{r}"
    );
    assert_eq!(r["links"], 2, "{r}");
    assert_eq!(r["inputs"], 36, "{r}");
    let windows = fake.log_windows();
    assert_eq!(windows.len(), 36, "one read an input");
    assert!(
        windows
            .iter()
            .all(|w| *w >= Duration::from_millis(2500) && *w < Duration::from_millis(3000)),
        "the log is read from the input that was sent, not further back, so one crash is not counted twice: {windows:?}"
    );
    let launches = fake
        .calls()
        .iter()
        .filter(|c| matches!(c, phonedriver_core::testing::Call::Relaunch(_)))
        .count();
    assert_eq!(launches, 2, "one fresh start after each crashing input");
    let stops = fake
        .calls()
        .iter()
        .filter(|c| {
            matches!(
                c,
                phonedriver_core::testing::Call::AppOp(phonedriver_core::device::AppOp::Stop, _)
            )
        })
        .count();
    assert_eq!(
        stops, 2,
        "the app is stopped before each fresh start, so Android's crash loop rule lets it start"
    );
}

fn crash_lines(r: &Value) -> Vec<&str> {
    r["crashes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_report_the_device_writes_late_is_waited_for_and_names_the_crash() {
    let (d, fake, _home) = setup(true);
    fake.set_running(&["com.example"]);
    fake.on_open(|url| {
        (url == "com.example://product/abc").then(|| "EXC_BREAKPOINT (SIGTRAP) in open".to_string())
    });
    fake.write_crash_reports_late(Duration::from_secs(24), Duration::from_secs(35));
    let r = ok(&d, "routes", json!({"app": "com.example", "fuzz": true})).await;
    assert_eq!(
        crash_lines(&r),
        ["crash com.example://product/abc: EXC_BREAKPOINT (SIGTRAP) in open"],
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_report_that_never_comes_is_waited_for_once_and_no_more() {
    let (d, fake, _home) = setup(true);
    fake.set_running(&["com.example"]);
    fake.on_open(|url| url.ends_with("/abc").then(|| "never named".to_string()));
    fake.write_crash_reports_late(Duration::from_secs(3600), Duration::from_secs(35));
    let began = tokio::time::Instant::now();
    let r = ok(&d, "routes", json!({"app": "com.example", "fuzz": true})).await;
    assert_eq!(
        crash_lines(&r),
        [
            "crash com.example://tab/abc: the app's process ended and no crash was logged",
            "crash com.example://product/abc: the app's process ended and no crash was logged",
        ],
        "{r}"
    );
    let took = began.elapsed();
    assert!(
        took > Duration::from_secs(120) && took < Duration::from_secs(150),
        "one wait of 35 s for the run, not one a crash: {took:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn an_input_the_device_cannot_send_is_counted_and_the_others_go_on() {
    let (d, fake, _home) = setup(true);
    fake.set_running(&["com.example"]);
    fake.on_open(|_| None);
    fake.refuse_opening("%zz");
    let r = ok(&d, "routes", json!({"app": "com.example", "fuzz": true})).await;
    assert_eq!(r["inputs"], 34, "{r}");
    assert_eq!(r["unsent"], 2, "{r}");
    assert_eq!(r["crashes"].as_array().map(Vec::len), Some(0), "{r}");
}

#[tokio::test(start_paused = true)]
async fn routes_that_do_not_crash_report_none() {
    let (d, fake, _home) = setup(true);
    fake.set_running(&["com.example"]);
    fake.on_open(|_| None);
    let r = ok(&d, "routes", json!({"app": "com.example", "fuzz": true})).await;
    assert_eq!(r["crashes"].as_array().map(Vec::len), Some(0), "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_device_that_lists_no_routes_refuses_and_says_so() {
    let (d, _fake, _home) = setup(false);
    let e = err(&d, "routes", json!({"app": "com.example"})).await;
    assert!(e.message.contains("routes"), "{}", e.message);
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
async fn the_fuzzer_stops_when_its_client_goes_away() {
    let (d, fake, _home) = setup(true);
    fake.set_running(&["com.example"]);
    let e = progress::hung_up_by(
        Some(leaving(Duration::from_secs(7))),
        err(&d, "routes", json!({"app": "com.example", "fuzz": true})),
    )
    .await;
    assert!(e.message.contains("the client went away"), "{e:?}");
    let opened = fake
        .calls()
        .iter()
        .filter(|c| matches!(c, phonedriver_core::testing::Call::OpenUrl(..)))
        .count();
    assert!(opened <= 4, "{opened} inputs were sent");
}
