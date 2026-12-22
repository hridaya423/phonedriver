//! Decision D1328: the trial's semantic long press is one batch step of the testbed's own hold row. The actor asks the
//! platform for that one node, once, and sends no finger; a stopped device, a screen outside the app scope, a read that
//! names another control for the identity and a step that is not the batch's first all refuse before anything is sent.
//!
//! These are the daemon's own end-to-end tests over the fake device (`phonedriver_core::testing`). They live beside the
//! actor rather than in `tests/` because a test target needs the crate's binary profile, which `blaze` cannot codegen in
//! this tree (`ios_setup`'s coroutine, no-rustc E #85, reproduced with a filter that matches no test).

use std::sync::Arc;

use phonedriver_core::device::{Device, DeviceCore};
use phonedriver_core::error::Error;
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
use phonedriver_core::scope::AppScope;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};

use crate::daemon::policy::Policy;
use crate::daemon::rpc::RpcError;
use crate::daemon::trace::TraceOptions;
use crate::daemon::{Config, Daemon, DeviceSource, Listed};

/// The app the semantic long press is scoped to.
const TESTBED: &str = "dev.phonedriver.testbed";

/// One fake device, the only one this source has.
struct OneDevice(Arc<FakeDevice>);

#[async_trait::async_trait]
impl DeviceSource for OneDevice {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        let capabilities = <FakeDevice as DeviceCore>::info(&self.0).capabilities;
        Ok(vec![Listed {
            id: "fake:1".into(),
            model: "Fake".into(),
            os: Some("FakeOS 1".into()),
            tier: "fake".into(),
            capabilities,
        }])
    }
    async fn connect(&self, _id: &str) -> Result<Arc<dyn Device>, Error> {
        Ok(self.0.clone())
    }
}

/// The testbed's `hold` tab as the platform reads it: a row that advertises a long click, by an identity of its own, and
/// one that does not.
fn hold_tab(package: &str) -> RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":41,"type":"application","package":"{package}","layer":1,"bounds":[0,0,1080,2400]}}],"nodes":[
            {{"p":-1,"w":41,"cls":"android.widget.LinearLayout","b":[0,0,1080,2400],"f":"vV","n":"1"}},
            {{"p":0,"w":41,"cls":"android.widget.Button","text":"Hold row","b":[48,48,1032,180],"f":"vVe","a":["tap","long_tap"],"n":"2"}},
            {{"p":0,"w":41,"cls":"android.widget.Button","text":"Quiet row","b":[48,180,1032,312],"f":"vVe","a":["tap"],"n":"3"}},
            {{"p":0,"w":41,"cls":"android.widget.TextView","text":"state: none","b":[48,312,1032,380],"f":"vV"}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn daemon(
    trees: Vec<RawTree>,
    scope: Option<&str>,
) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let fake = Arc::new(FakeDevice::new(trees));
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::start(
        Arc::new(OneDevice(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
        TraceOptions::default(),
        Vec::new(),
        Policy::default(),
        scope.map(|list| AppScope::parse(list).unwrap().unwrap()),
    );
    (d, fake, home)
}

async fn ok(d: &Daemon, method: &str, params: Value) -> Value {
    d.call("default", method, params)
        .await
        .unwrap_or_else(|e| panic!("{method} failed: {e:?}"))
}

/// The ref the screen this session was shown gave the element with this label.
fn ref_of(shown: &Value, label: &str) -> String {
    shown["elements"]
        .as_array()
        .and_then(|all| all.iter().find(|e| e["label"] == label))
        .and_then(|e| e["ref"].as_str())
        .unwrap_or_else(|| panic!("no element reads {label:?} in {shown}"))
        .to_string()
}

/// Every press the platform's own long click was asked for, by app and by the identity of the node.
fn asked(fake: &FakeDevice) -> Vec<(String, String)> {
    fake.calls()
        .iter()
        .filter_map(|c| match c {
            Call::LongClick(app, identity) => Some((app.0.clone(), identity.clone())),
            _ => None,
        })
        .collect()
}

fn gestures(fake: &FakeDevice) -> usize {
    fake.calls()
        .iter()
        .filter(|c| matches!(c, Call::Gesture(_)))
        .count()
}

fn hold_step(row: &str) -> Value {
    json!({"kind": "long_press_observed", "row": row})
}

/// Why the one press did not happen: a batch replies with the step that failed, and a call refused before its first
/// step replies with the error itself.
fn refusal_of(reply: Result<Value, RpcError>) -> String {
    let done = match reply {
        Err(e) => return e.message,
        Ok(done) => done,
    };
    match done.get("failed") {
        Some(failed) => failed["error"]["message"]
            .as_str()
            .unwrap_or_else(|| panic!("a step failed without a reason: {done}"))
            .to_string(),
        None => panic!("the step was not refused: {done}"),
    }
}

#[tokio::test(start_paused = true)]
async fn the_trial_row_is_pressed_once_by_the_platform_and_no_finger_is_sent() {
    let (d, fake, _home) = daemon(vec![hold_tab(TESTBED)], None);
    let shown = ok(&d, "snapshot", json!({"elements": true})).await;
    let row = ref_of(&shown, "Hold row");
    ok(&d, "batch", json!({"steps": [hold_step(&row)]})).await;
    assert_eq!(
        asked(&fake),
        vec![(TESTBED.to_string(), "2".to_string())],
        "one request, for the row's own node"
    );
    assert_eq!(gestures(&fake), 0, "the trial sends no finger");
}

/// A duration is still a finger held for it: `long` is never read as the trial, whatever the row advertises.
#[tokio::test(start_paused = true)]
async fn an_ordinary_long_tap_is_a_held_finger_and_never_the_trial() {
    let (d, fake, _home) = daemon(vec![hold_tab(TESTBED)], None);
    let shown = ok(&d, "snapshot", json!({"elements": true})).await;
    let row = ref_of(&shown, "Hold row");
    ok(
        &d,
        "act",
        json!({"action": {"kind": "tap", "target": {"ref": row}, "long": 800}}),
    )
    .await;
    assert!(asked(&fake).is_empty(), "an 800 ms tap is no trial");
    assert_eq!(gestures(&fake), 1, "it is the one held finger it was");
}

#[tokio::test(start_paused = true)]
async fn a_stopped_device_takes_no_trial_press() {
    let (d, fake, _home) = daemon(vec![hold_tab(TESTBED)], None);
    let shown = ok(&d, "snapshot", json!({"elements": true})).await;
    let row = ref_of(&shown, "Hold row");
    fake.emit(phonedriver_core::device::DeviceEvent::Stopped {
        at: "14:02:07".into(),
    });
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let refused = refusal_of(
        d.call("default", "batch", json!({"steps": [hold_step(&row)]}))
            .await,
    );
    assert!(asked(&fake).is_empty(), "{refused}");
    assert_eq!(gestures(&fake), 0, "{refused}");
}

#[tokio::test(start_paused = true)]
async fn a_screen_outside_the_app_scope_takes_no_trial_press() {
    let (d, fake, _home) = daemon(vec![hold_tab(TESTBED)], Some("com.mine"));
    ok(&d, "snapshot", json!({"elements": true})).await;
    let refused = refusal_of(
        d.call("default", "batch", json!({"steps": [hold_step("@e2")]}))
            .await,
    );
    assert!(asked(&fake).is_empty(), "{refused}");
    assert_eq!(gestures(&fake), 0, "{refused}");
}

#[tokio::test(start_paused = true)]
async fn a_row_whose_identity_another_control_holds_is_refused_before_anything_is_sent() {
    let mut tree = hold_tab(TESTBED);
    let mut second = tree.nodes[1].clone();
    second.label = Some("Pin to top".into());
    second.bounds.y = 600.0;
    tree.nodes.push(second);
    let (d, fake, _home) = daemon(vec![tree], None);
    let shown = ok(&d, "snapshot", json!({"elements": true})).await;
    let row = ref_of(&shown, "Hold row");
    let refused = refusal_of(
        d.call("default", "batch", json!({"steps": [hold_step(&row)]}))
            .await,
    );
    assert!(asked(&fake).is_empty(), "{refused}");
    assert_eq!(gestures(&fake), 0, "{refused}");
}

#[tokio::test(start_paused = true)]
async fn a_trial_press_that_is_not_the_first_step_of_its_batch_is_refused() {
    let (d, fake, _home) = daemon(vec![hold_tab(TESTBED)], None);
    let shown = ok(&d, "snapshot", json!({"elements": true})).await;
    let row = ref_of(&shown, "Hold row");
    let steps = json!({"steps": [{"kind": "snapshot"}, hold_step(&row)]});
    let refused = refusal_of(d.call("default", "batch", steps).await);
    assert!(asked(&fake).is_empty(), "{refused}");
}
