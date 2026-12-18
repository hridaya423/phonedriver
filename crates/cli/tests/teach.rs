use std::sync::Arc;
use std::time::Duration;

use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::{DeviceEvent, Touch};
use phonedriver_core::geometry::{Point, Scale};
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::FakeDevice;
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use crate::fakes::{OneDevice, tree};

struct Teach {
    d: Arc<Daemon>,
    fake: Arc<FakeDevice>,
    lines: tokio::sync::mpsc::UnboundedReceiver<String>,
    teacher: JoinHandle<Result<Value, phonedriver::daemon::rpc::RpcError>>,
    _home: tempfile::TempDir,
}

async fn teach(first: RawTree) -> Teach {
    let home = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeDevice::new(vec![first]));
    let d = Daemon::new(
        Arc::new(OneDevice(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    let (tx, lines) = tokio::sync::mpsc::unbounded_channel();
    let teacher = tokio::spawn({
        let d = d.clone();
        async move {
            phonedriver::daemon::progress::told(Some(tx), d.call("teacher", "teach", json!({})))
                .await
        }
    });
    let mut t = Teach {
        d,
        fake,
        lines,
        teacher,
        _home: home,
    };
    assert_eq!(t.line().await, "watching Fake");
    t
}

impl Teach {
    async fn line(&mut self) -> String {
        tokio::time::timeout(Duration::from_secs(5), self.lines.recv())
            .await
            .expect("a line within 5 s")
            .expect("the teaching is still on")
    }

    fn touch(&self, t: Touch) {
        for _ in 0..500 {
            if self.fake.touch(t) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the daemon never read the device's touches");
    }

    fn tap(&self, x: f32, y: f32) {
        self.drag((x, y), (x, y), 80);
    }

    fn drag(&self, from: (f32, f32), to: (f32, f32), ms: u32) {
        let at = |(x, y): (f32, f32)| Point { x, y };
        self.touch(Touch::Down { at: at(from) });
        self.touch(Touch::Up {
            from: at(from),
            to: at(to),
            ms,
            fingers: 1,
        });
    }

    async fn show(&self, next: RawTree) {
        self.fake.set_tree(next);
        self.fake.emit(DeviceEvent::WindowChanged { package: None });
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    async fn stop(self) -> Value {
        let stopped = self
            .d
            .call("someone else", "teach", json!({"stop": true}))
            .await
            .unwrap();
        assert_eq!(stopped["stopped"], true, "{stopped}");
        self.teacher.await.unwrap().unwrap()
    }
}

fn form(name: &str, password: &str) -> RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"{name}","desc":"Full name","b":[0,100,360,160],"f":"vVeEF","a":["tap","set_text"]}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"{password}","desc":"Password","b":[0,200,360,260],"f":"vVeEFP","a":["tap","set_text"]}},
        {{"p":0,"w":1,"cls":"android.widget.Button","text":"Sign in","b":[0,300,360,360],"f":"vVe","a":["tap"]}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn actions(done: &Value) -> Vec<Value> {
    done["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["params"]["action"].clone())
        .collect()
}

#[tokio::test]
async fn each_tap_becomes_a_step_named_by_the_label_and_role_under_the_finger() {
    let mut t = teach(tree(&["Network & internet", "Connected devices"])).await;
    t.tap(180.0, 130.0);
    assert_eq!(t.line().await, "  1 tap \"Network & internet\"");
    t.show(tree(&["Back", "Internet", "Calls & SMS"])).await;
    t.tap(100.0, 230.0);
    assert_eq!(t.line().await, "  2 tap \"Internet\"");
    let done = t.stop().await;
    assert_eq!(
        actions(&done),
        [
            json!({"kind": "tap", "target": {"text": "Network & internet", "role": "button"}, "count": null, "long": null}),
            json!({"kind": "tap", "target": {"text": "Internet", "role": "button"}, "count": null, "long": null}),
        ]
    );
    let steps = done["steps"].as_array().unwrap();
    assert_eq!(steps[0]["method"], "act");
    assert_eq!(steps[0]["changed"], true, "{}", steps[0]);
    assert_eq!(steps[1]["changed"], false, "{}", steps[1]);
    assert_eq!(steps[0]["on"], json!({"app": "com.example", "over": false}));
    assert!(steps.iter().all(|s| s["by_position"].is_null()), "{done}");
}

#[tokio::test]
async fn typed_text_is_a_blank_with_its_example_and_a_password_is_a_secret_never_kept() {
    let mut t = teach(form("", "")).await;
    t.tap(180.0, 130.0);
    assert_eq!(t.line().await, "  1 tap textbox \"Full name\"");
    t.show(form("Ada Lovelace", "")).await;
    t.tap(180.0, 230.0);
    assert_eq!(
        t.line().await,
        "  2 type {{full_name:Ada Lovelace}} --into textbox \"Full name\""
    );
    assert_eq!(t.line().await, "  3 tap password \"Password\"");
    t.show(form("Ada Lovelace", "Pw-teach-77qz")).await;
    t.tap(180.0, 330.0);
    assert_eq!(
        t.line().await,
        "  4 type secret --into password \"Password\""
    );
    assert_eq!(t.line().await, "  5 tap \"Sign in\"");
    let snapshot = t.d.call("teacher", "snapshot", json!({})).await.unwrap();
    let done = t.stop().await;
    let a = actions(&done);
    assert_eq!(
        a[1],
        json!({"kind": "type", "text": "{{full_name:Ada Lovelace}}", "into": {"text": "Full name", "role": "text_field"},
               "mode": null, "secret": false, "submit": false, "append": false})
    );
    assert_eq!(a[3]["secret"], true);
    assert!(a[3].get("text").is_none(), "{}", a[3]);
    assert_eq!(
        a[3]["into"],
        json!({"text": "Password", "role": "secure_field"})
    );
    assert!(!done.to_string().contains("Pw-teach-77qz"), "{done}");
    assert!(
        !snapshot.to_string().contains("Pw-teach-77qz"),
        "{snapshot}"
    );
}

#[tokio::test]
async fn another_session_cannot_drive_while_a_person_teaches_and_can_once_it_stops() {
    let t = teach(tree(&["Pay"])).await;
    let e =
        t.d.call(
            "agent",
            "act",
            json!({"action": {"kind": "tap", "target": {"text": "Pay"}}, "share": true}),
        )
        .await
        .unwrap_err();
    assert!(e.message.contains("teacher"), "{}", e.message);
    let again = t.d.call("agent", "teach", json!({})).await.unwrap_err();
    assert!(again.message.contains("teacher"), "{}", again.message);
    let d = t.d.clone();
    let done = t.stop().await;
    assert_eq!(done["steps"], json!([]));
    d.call("teacher", "release", json!({})).await.unwrap();
    d.call("agent", "snapshot", json!({})).await.unwrap();
    let e = d
        .call("agent", "teach", json!({"stop": true}))
        .await
        .unwrap_err();
    assert!(
        e.message.contains("nothing is being taught"),
        "{}",
        e.message
    );
}

#[tokio::test]
async fn a_taught_tap_on_pay_is_asked_about_on_every_replay() {
    use crate::guard_rig::{PLACE_ORDER, checkout};
    use phonedriver_core::device::Gesture;
    use phonedriver_core::testing::Call;

    let mut t = teach(checkout()).await;
    t.tap(180.0, 425.0);
    assert_eq!(t.line().await, format!("  1 tap \"{PLACE_ORDER}\""));
    let d = t.d.clone();
    let fake = t.fake.clone();
    let done = t.stop().await;
    let step = &done["steps"][0];
    assert_eq!(step["params"]["action"]["target"]["text"], PLACE_ORDER);
    let gestures = || {
        fake.calls()
            .iter()
            .filter(|c| matches!(c, Call::Gesture(Gesture { .. })))
            .count()
    };
    let replay = |approval: Option<&str>| {
        let mut p = step["params"].clone();
        p["settle"] = json!(false);
        if let Some(a) = approval {
            p["approval"] = json!(a);
        }
        let d = d.clone();
        async move { d.call("teacher", "act", p).await }
    };
    for _ in 0..2 {
        let held = replay(None).await.expect_err("a taught Pay is held");
        assert_eq!(held.code, -32019, "{}", held.message);
        assert_eq!(gestures(), 0);
    }
    replay(Some("once")).await.unwrap();
    assert_eq!(gestures(), 1);
    let again = replay(None).await.expect_err("an approval covers one tap");
    assert_eq!(again.code, -32019);
    assert_eq!(gestures(), 1);
}
