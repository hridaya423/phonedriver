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

fn gallery() -> RawTree {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,0,360,500],"f":"vVe","a":["scroll_down"]},
        {"p":1,"w":1,"cls":"android.widget.TextView","text":"Row 1","b":[0,0,360,100],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.ImageView","desc":"Photo","b":[0,520,360,780],"f":"vVe"}]}"#;
    RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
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
async fn a_touch_on_nothing_with_a_name_is_kept_as_its_point_and_a_touch_on_nothing_is_not_kept() {
    let mut t = teach(crate::fakes::bar_tree()).await;
    t.tap(32.0, 32.0);
    let line = t.line().await;
    assert_eq!(line, "  1 tap 32,32", "{line}");
    t.tap(500.0, 900.0);
    assert_eq!(
        t.line().await,
        "  ? a touch at 500,900, where the screen showed nothing; not saved"
    );
    t.touch(Touch::Down {
        at: Point { x: 100.0, y: 130.0 },
    });
    t.touch(Touch::Up {
        from: Point { x: 100.0, y: 130.0 },
        to: Point { x: 140.0, y: 130.0 },
        ms: 300,
        fingers: 2,
    });
    assert_eq!(
        t.line().await,
        "  ? a touch with 2 fingers at 100,130; not saved"
    );
    let done = t.stop().await;
    assert_eq!(done["unmapped"], 2);
    let steps = done["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 1, "{done}");
    assert_eq!(
        steps[0]["params"]["action"]["target"],
        json!({"point": {"x": 32.0, "y": 32.0}})
    );
    assert_eq!(steps[0]["by_position"], true);
}

#[tokio::test]
async fn a_swipe_over_a_list_is_a_scroll_and_elsewhere_a_swipe_and_from_the_edge_back() {
    let mut t = teach(gallery()).await;
    t.drag((180.0, 400.0), (180.0, 100.0), 300);
    assert_eq!(t.line().await, "  1 scroll down");
    t.drag((300.0, 650.0), (60.0, 650.0), 150);
    assert_eq!(
        t.line().await,
        "  2 swipe left --from \"Photo\" --distance 0.67"
    );
    t.drag((4.0, 300.0), (200.0, 300.0), 200);
    assert_eq!(t.line().await, "  3 press back");
    t.tap(180.0, 650.0);
    t.touch(Touch::Down {
        at: Point { x: 180.0, y: 50.0 },
    });
    t.touch(Touch::Up {
        from: Point { x: 180.0, y: 50.0 },
        to: Point { x: 182.0, y: 51.0 },
        ms: 900,
        fingers: 1,
    });
    assert_eq!(t.line().await, "  4 tap \"Photo\"");
    assert_eq!(t.line().await, "  5 long-press \"Row 1\"");
    let done = t.stop().await;
    let a = actions(&done);
    assert_eq!(
        a[0],
        json!({"kind": "scroll", "direction": "down", "in": null, "until": null, "max": null})
    );
    assert_eq!(a[1]["kind"], "swipe");
    assert_eq!(a[1]["direction"], "left");
    assert_eq!(a[1]["from"], json!({"text": "Photo", "role": "image"}));
    assert_eq!(a[1]["fast"], true);
    assert_eq!(a[2], json!({"kind": "press", "key": "back"}));
    assert_eq!(a[4]["long"], 900);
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
async fn a_control_with_no_label_is_kept_by_its_id_and_shown_by_the_label_across_its_row() {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"Use Wi-Fi","b":[0,100,280,160],"f":"vVe","a":["tap"]},
        {"p":0,"w":1,"cls":"android.widget.Switch","id":"com.example:id/switchWidget","b":[280,100,360,160],"f":"vVe","a":["tap"]}]}"#;
    let mut t = teach(RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()).await;
    t.tap(320.0, 130.0);
    assert_eq!(t.line().await, "  1 tap switch \"Use Wi-Fi\"");
    let done = t.stop().await;
    assert_eq!(
        actions(&done)[0]["target"],
        json!({"id": "com.example:id/switchWidget", "text": "Use Wi-Fi", "role": "switch"})
    );
}

/// Decision D244: a label changes with the language and an id does not, so a labelled control with an id of its own
/// is kept by the id, and still shown by its label.
#[tokio::test]
async fn a_labelled_control_with_an_id_of_its_own_is_kept_by_the_id_with_its_label_beside_it() {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.Button","id":"com.example:id/save","text":"Save","b":[0,100,360,160],"f":"vVe","a":["tap"]}]}"#;
    let mut t = teach(RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()).await;
    t.tap(180.0, 130.0);
    assert_eq!(t.line().await, "  1 tap \"Save\"");
    let done = t.stop().await;
    assert_eq!(
        actions(&done)[0]["target"],
        json!({"id": "com.example:id/save", "text": "Save", "role": "button"})
    );
}

fn sign_up(value: &str, keyboard: bool) -> RawTree {
    field_over_keys(value, keyboard, "vVeEF")
}

fn field_over_keys(value: &str, keyboard: bool, flags: &str) -> RawTree {
    let (window, keys) = if keyboard {
        (
            r#"{"id":2,"type":"input_method","bounds":[0,500,360,800]},"#,
            r#",{"p":-1,"w":2,"cls":"android.widget.FrameLayout","b":[0,500,360,800],"f":"vVe"},
        {"p":2,"w":2,"cls":"android.widget.Button","desc":"i","b":[80,680,120,720],"f":"vVe","a":["tap"]}"#,
        )
    } else {
        ("", "")
    };
    let json = format!(
        r#"{{"windows":[{window}{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"{value}","desc":"Email","b":[0,200,360,260],"f":"{flags}","a":["tap","set_text"]}}{keys}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

#[tokio::test]
async fn a_key_tapped_before_the_keyboard_could_be_read_is_not_said_to_have_touched_nothing() {
    let mut t = teach(sign_up("", false)).await;
    t.tap(100.0, 700.0);
    tokio::time::sleep(Duration::from_millis(100)).await;
    t.show(sign_up("i", true)).await;
    assert_eq!(
        t.line().await,
        "  ? a touch at 100,700 before the keyboard could be read: check the typed text for this key"
    );
    let done = t.stop().await;
    assert_eq!(done["unmapped"], 0, "{done}");
    assert_eq!(actions(&done)[0]["kind"], "type", "{done}");
}

/// Where a key is says what it types, so no such line gives the point while a password field is on screen.
#[tokio::test]
async fn a_key_tapped_early_under_a_password_field_is_told_without_its_point() {
    let mut t = teach(field_over_keys("", false, "vVeEFP")).await;
    t.tap(100.0, 700.0);
    tokio::time::sleep(Duration::from_millis(100)).await;
    t.show(field_over_keys("\u{2022}", true, "vVeEFP")).await;
    assert_eq!(
        t.line().await,
        "  ? a touch before the keyboard could be read: check the typed text for this key"
    );
    t.show(field_over_keys("\u{2022}", false, "vVeEFP")).await;
    t.tap(100.0, 700.0);
    assert_eq!(t.line().await, "  1 type secret --into password \"Email\"");
    assert_eq!(
        t.line().await,
        "  ? a touch where the screen showed nothing; not saved"
    );
    t.stop().await;
}

#[tokio::test]
async fn a_touch_on_nothing_just_before_the_stop_is_still_told() {
    let t = teach(sign_up("", false)).await;
    t.tap(100.0, 700.0);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let Teach {
        d,
        mut lines,
        teacher,
        ..
    } = t;
    d.call("someone else", "teach", json!({"stop": true}))
        .await
        .unwrap();
    let done = teacher.await.unwrap().unwrap();
    assert_eq!(done["unmapped"], 1, "{done}");
    assert_eq!(
        lines.recv().await.unwrap(),
        "  ? a touch at 100,700, where the screen showed nothing; not saved"
    );
}

#[tokio::test]
async fn a_touch_above_the_keyboard_is_a_step_and_one_on_its_keys_is_typing() {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]},
        {"id":2,"type":"input_method","package":"com.google.android.inputmethod.latin","bounds":[0,500,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"Dark theme","b":[0,300,360,360],"f":"vVe","a":["tap"]},
        {"p":-1,"w":2,"cls":"android.widget.FrameLayout","b":[0,40,360,800],"f":"vVe"},
        {"p":2,"w":2,"cls":"android.widget.Button","desc":"q","b":[0,520,36,580],"f":"vVe","a":["tap"]}]}"#;
    let mut t = teach(RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()).await;
    t.tap(18.0, 550.0);
    t.tap(180.0, 330.0);
    assert_eq!(t.line().await, "  1 tap \"Dark theme\"");
    let done = t.stop().await;
    assert_eq!(done["steps"].as_array().unwrap().len(), 1, "{done}");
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

/// A touch is read against the screen under the finger when it went down, even when the daemon is busy and the
/// screen's change is already queued beside it (decision D291): on a busy machine the daemon took either first, and
/// a tap that switched a tab was saved against the tab it switched to.
#[tokio::test(start_paused = true)]
async fn a_touch_queued_beside_the_screen_change_it_caused_is_read_against_the_screen_it_began_on()
{
    let mut t = teach(tree(&["Taps", "Text", "b1"])).await;
    let screens = [
        tree(&["Taps", "Text", "b1"]),
        tree(&["Taps", "Other", "Clear"]),
    ];
    let mut taught = Vec::new();
    for i in 0..20 {
        let at = Point { x: 180.0, y: 230.0 };
        t.touch(Touch::Down { at });
        t.fake.set_tree(screens[(i + 1) % 2].clone());
        t.fake.emit(DeviceEvent::WindowChanged { package: None });
        t.touch(Touch::Up {
            from: at,
            to: at,
            ms: 80,
            fingers: 1,
        });
        taught.push(t.line().await);
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    let want: Vec<String> = (0..20)
        .map(|i| format!("{:>3} tap \"{}\"", i + 1, ["Text", "Other"][i % 2]))
        .collect();
    assert_eq!(taught, want);
    t.stop().await;
}
