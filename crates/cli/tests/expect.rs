use std::sync::{Arc, Mutex};

use crate::fakes::OneDevice;
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::Device;
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};

const APP: &str = "com.example.chrome";
const PAY: &str = "Pay now · $34.10";

fn screen(texts: &[&str], buttons: &[&str]) -> RawTree {
    let mut nodes = vec![
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#
            .to_string(),
    ];
    for (i, t) in texts.iter().enumerate() {
        let top = 20 + 40 * i as i32;
        nodes.push(format!(
            r#"{{"p":0,"w":1,"cls":"android.widget.TextView","text":"{t}","b":[0,{top},360,{}],"f":"vVe"}}"#,
            top + 30
        ));
    }
    for (i, t) in buttons.iter().enumerate() {
        let top = 300 + 100 * i as i32;
        nodes.push(format!(
            r#"{{"p":0,"w":1,"cls":"android.widget.Button","text":"{t}","b":[0,{top},360,{}],"f":"vVe","a":["tap"]}}"#,
            top + 60
        ));
    }
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"{APP}","bounds":[0,0,360,800]}}],"nodes":[{}]}}"#,
        nodes.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn button_at(y: f32, buttons: &[&str]) -> Option<String> {
    let i = ((y - 300.0) / 100.0).floor();
    (i >= 0.0).then(|| buttons.get(i as usize).map(|b| b.to_string()))?
}

struct Rig {
    d: Arc<Daemon>,
    fake: Arc<FakeDevice>,
    buttons: Arc<Mutex<Vec<String>>>,
    _home: tempfile::TempDir,
}

type Script = Vec<(&'static str, Vec<&'static str>, Vec<&'static str>)>;

fn rig(first: (&[&str], &[&str]), after: Script) -> Rig {
    let fake = Arc::new(FakeDevice::new(vec![screen(first.0, first.1)]));
    fake.install(&[(APP, "Chrome")]);
    let shown: Arc<Mutex<Vec<String>>> = Arc::default();
    let buttons: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(
        first.1.iter().map(ToString::to_string).collect(),
    ));
    let (seen, on) = (shown.clone(), buttons.clone());
    fake.on_gesture(move |g| {
        let at = g.fingers.first()?.first()?.at;
        let now: Vec<String> = on.lock().unwrap().clone();
        let refs: Vec<&str> = now.iter().map(String::as_str).collect();
        let label = button_at(at.y, &refs)?;
        seen.lock().unwrap().push(label.clone());
        let (_, texts, next) = after.iter().find(|(b, ..)| *b == label)?.clone();
        *on.lock().unwrap() = next.iter().map(ToString::to_string).collect();
        Some(vec![screen(&texts, &next)])
    });
    let home = tempfile::tempdir().unwrap();
    let device: Arc<dyn Device> = fake.clone();
    let d = Daemon::new(
        Arc::new(OneDevice(device)),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    Rig {
        d,
        fake,
        buttons,
        _home: home,
    }
}

impl Rig {
    async fn call(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.d.call("s", method, params).await
    }

    async fn ok(&self, method: &str, params: Value) -> Value {
        self.call(method, params)
            .await
            .unwrap_or_else(|e| panic!("{method} failed: {e:?}"))
    }

    async fn launch(&self, expect: &[&str]) -> Result<Value, RpcError> {
        let p = json!({"action": {"kind": "launch", "app": "Chrome"}, "expect": expect});
        self.call("act", p).await
    }

    fn taps(&self) -> usize {
        self.fake
            .calls()
            .iter()
            .filter(|c| matches!(c, Call::Gesture(_)))
            .count()
    }
}

fn first_run() -> Script {
    vec![
        (
            "Stay signed out",
            vec!["Make it yours"],
            vec!["No thanks", "Turn on sync"],
        ),
        ("No thanks", vec!["Search or type URL"], vec!["Menu"]),
    ]
}

#[tokio::test(start_paused = true)]
async fn a_launch_dismisses_the_first_run_screens_its_orders_name_and_says_so() {
    let rig = rig((&["Sign in"], &["Stay signed out", "Sign in"]), first_run());
    let r = rig
        .launch(&["dismiss:\"Stay signed out\"", "dismiss:\"No thanks\""])
        .await
        .unwrap();
    assert_eq!(
        r["summary"],
        "launched Chrome · dismissed \"Stay signed out\", \"No thanks\" (standing orders)",
        "{r}"
    );
    assert_eq!(rig.taps(), 2);
    assert_eq!(
        r["dismissed"],
        json!([
            {"label": "Stay signed out", "did": "dismissed"},
            {"label": "No thanks", "did": "dismissed"}
        ])
    );
    let text = r["observation"]["text"].as_str().unwrap();
    assert!(text.contains("Search or type URL"), "{text}");
}

#[tokio::test(start_paused = true)]
async fn a_label_on_an_ordinary_screen_after_a_tap_is_never_tapped() {
    let rig = rig(
        (&["Home"], &["Open offers"]),
        vec![("Open offers", vec!["Offers"], vec!["No thanks", "Menu"])],
    );
    rig.launch(&[]).await.unwrap();
    let p = json!({
        "action": {"kind": "tap", "target": {"text": "Open offers"}},
        "expect": ["dismiss:\"No thanks\""]
    });
    let r = rig.ok("act", p).await;
    assert!(!r["summary"].as_str().unwrap().contains("dismissed"), "{r}");
    assert_eq!(rig.taps(), 1);
}

const LABELS: [&str; 5] = [
    "Place order · $34.10",
    "Send",
    "Delete photo",
    "Install",
    "Back",
];

fn guarded(label: usize, ask: &[bool; 3]) -> bool {
    match label {
        0 => true,
        1 => ask[0],
        2 => ask[1],
        3 => ask[2],
        _ => false,
    }
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(24))]

    /// An order is a tap like any other: whatever the orders, the asked categories and the approval, no tap on a button
    /// the guard holds reaches the device unless the call is autonomous, and then the call returns the guard's question.
    #[test]
    fn an_order_never_taps_a_guarded_button_without_the_humans_answer(
        orders in proptest::collection::vec(0usize..5, 1..4),
        ask in proptest::array::uniform3(proptest::bool::ANY),
        autonomous in proptest::bool::ANY,
    ) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap();
        rt.block_on(async {
            let rig = rig((&["Welcome"], &LABELS), vec![]);
            let asked: Vec<&str> = ["send", "delete", "install"]
                .iter()
                .zip(ask)
                .filter(|(_, on)| *on)
                .map(|(c, _)| *c)
                .collect();
            let expect: Vec<String> = orders
                .iter()
                .map(|i| format!("dismiss:\"{}\"", LABELS[*i]))
                .collect();
            let mut p = json!({
                "action": {"kind": "launch", "app": "Chrome"},
                "expect": expect,
                "ask": asked,
            });
            if autonomous {
                p["approval"] = json!("autonomous");
            }
            let first = orders[0];
            let r = rig.call("act", p).await;
            if guarded(first, &ask) && !autonomous {
                let e = r.expect_err("the guard holds it");
                proptest::prop_assert_eq!(e.code, -32019);
                proptest::prop_assert_eq!(rig.taps(), 0);
            } else {
                r.unwrap();
                proptest::prop_assert_eq!(rig.taps(), 3);
            }
            let wrong = rig.fake.calls().iter().any(|c| match c {
                Call::Gesture(g) => {
                    let y = g.fingers[0][0].at.y;
                    button_at(y, &LABELS).as_deref() != Some(LABELS[first])
                }
                _ => false,
            });
            proptest::prop_assert!(!wrong, "a tap landed on a button no order names first");
            Ok(())
        })?;
    }
}

fn late_rig_with(late: usize, second: &'static str) -> Rig {
    let rig = rig((&["Sign in"], &["Stay signed out", "Sign in"]), Vec::new());
    let on = rig.buttons.clone();
    rig.fake.on_gesture(move |g| {
        let at = g.fingers.first()?.first()?.at;
        let now: Vec<String> = on.lock().unwrap().clone();
        let refs: Vec<&str> = now.iter().map(String::as_str).collect();
        let label = button_at(at.y, &refs)?;
        let (texts, next): (Vec<&str>, Vec<&str>) = match label.as_str() {
            "Stay signed out" => (
                vec!["Notifications make things easier"],
                vec![second, "Continue"],
            ),
            "No thanks" => (vec!["New tab"], vec!["Search or type URL"]),
            "Search or type URL" => (vec!["Typing"], vec!["Go"]),
            _ => return None,
        };
        *on.lock().unwrap() = next.iter().map(ToString::to_string).collect();
        let mut trees = vec![
            screen(&["Make it yours"], &[]);
            if label == "Stay signed out" { late } else { 0 }
        ];
        trees.push(screen(&texts, &next));
        Some(trees)
    });
    rig
}

fn chain() -> Value {
    json!({
        "steps": [
            {"kind": "launch", "app": "Chrome"},
            {"kind": "tap", "target": {"text": "Search or type URL"}}
        ],
        "expect": ["dismiss:\"Stay signed out\"", "dismiss:\"No thanks\"", "dismiss:\"Share\""]
    })
}

const LATE: usize = 17;

#[tokio::test(start_paused = true)]
async fn a_late_first_run_page_never_has_a_guarded_button_tapped_by_an_order() {
    let rig = late_rig_with(LATE, PAY);
    let mut c = chain();
    c["expect"]
        .as_array_mut()
        .unwrap()
        .push(json!(format!("dismiss:\"{PAY}\"")));
    let r = rig.ok("batch", c).await;
    assert_eq!(r["ok"], false, "{r}");
    assert_eq!(r["failed"]["step"], 2, "{r}");
    assert_eq!(r["failed"]["error"]["code"], -32019, "{r}");
    assert_eq!(rig.taps(), 1);
}
