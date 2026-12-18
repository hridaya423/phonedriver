use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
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
