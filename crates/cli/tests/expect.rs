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
    first: (Vec<String>, Vec<String>),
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
        first: (
            first.0.iter().map(ToString::to_string).collect(),
            first.1.iter().map(ToString::to_string).collect(),
        ),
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

    fn back_to_the_first_screen(&self) {
        let texts: Vec<&str> = self.first.0.iter().map(String::as_str).collect();
        let buttons: Vec<&str> = self.first.1.iter().map(String::as_str).collect();
        *self.buttons.lock().unwrap() = self.first.1.clone();
        self.fake.set_tree(screen(&texts, &buttons));
    }

    async fn serve(&self) -> std::path::PathBuf {
        let socket = if cfg!(windows) {
            std::path::PathBuf::from(format!(
                r"\\.\pipe\phonedriver-test-{}-{}-expect",
                std::process::id(),
                self._home.path().file_name().unwrap().to_string_lossy()
            ))
        } else {
            self._home.path().join("run").join("d.sock")
        };
        let listener = phonedriver::daemon::socket::listen(&socket).await.unwrap();
        tokio::spawn(self.d.clone().serve_on(listener));
        socket
    }

    async fn cli(&self, socket: &std::path::Path, args: &[&str]) -> (bool, String) {
        let mut c = assert_cmd::Command::cargo_bin("phonedriver").unwrap();
        c.env("PHONEDRIVER_HOME", self._home.path())
            .env("PHONEDRIVER_SOCKET", socket)
            .env_remove("PHONEDRIVER_SESSION")
            .env_remove("PHONEDRIVER_DEVICE")
            .env_remove("PHONEDRIVER_SECRET")
            .env_remove("PHONEDRIVER_ASK")
            .args(args);
        let out = tokio::task::spawn_blocking(move || c.output().unwrap())
            .await
            .unwrap();
        let shown = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.success(), shown)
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
async fn without_orders_a_launch_leaves_the_first_run_screen_as_it_was() {
    let rig = rig((&["Sign in"], &["Stay signed out", "Sign in"]), first_run());
    let r = rig.launch(&[]).await.unwrap();
    assert_eq!(r["summary"], "launched Chrome", "{r}");
    assert_eq!(rig.taps(), 0);
    assert!(r.get("dismissed").is_none(), "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_launch_of_an_app_that_was_already_running_taps_no_label_on_its_page() {
    let rig = rig((&["Article"], &["Share", "Menu"]), first_run());
    rig.fake.set_running(&[APP]);
    let r = rig.launch(&["dismiss:\"Share\""]).await.unwrap();
    assert_eq!(r["summary"], "launched Chrome", "{r}");
    assert_eq!(rig.taps(), 0);
}

#[tokio::test(start_paused = true)]
async fn an_open_in_an_app_that_was_already_running_taps_no_label_on_its_page() {
    let rig = rig((&["Article"], &["Share", "Menu"]), first_run());
    rig.fake.set_running(&[APP]);
    let p = json!({
        "action": {"kind": "open", "url": "https://example.com", "app": "Chrome"},
        "expect": ["dismiss:\"Share\""]
    });
    let r = rig.ok("act", p).await;
    assert!(!r["summary"].as_str().unwrap().contains("dismissed"), "{r}");
    assert_eq!(rig.taps(), 0);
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

fn asked(question: Option<&str>) -> RawTree {
    alert_with(question, "Allow")
}

fn alert_with(question: Option<&str>, other: &str) -> RawTree {
    let app = r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#;
    let (windows, nodes) = match question {
        Some(q) => (
            r#"{"id":2,"type":"alert","package":"com.apple.springboard","layer":2,"bounds":[40,260,320,480]},"#,
            format!(
                r#"{{"p":-1,"w":2,"cls":"android.widget.FrameLayout","b":[40,260,320,480],"f":"vVe"}},
                {{"p":0,"w":2,"cls":"android.widget.TextView","text":"{q}","b":[60,280,300,360],"f":"vVe"}},
                {{"p":0,"w":2,"cls":"android.widget.Button","text":"Don’t Allow","b":[60,400,170,460],"f":"vVe","a":["tap"]}},
                {{"p":0,"w":2,"cls":"android.widget.Button","text":"{other}","b":[190,400,300,460],"f":"vVe","a":["tap"]}},
                {app}"#
            ),
        ),
        None => ("", app.to_string()),
    };
    let json = format!(
        r#"{{"windows":[{windows}{{"id":1,"type":"application","package":"{APP}","bounds":[0,0,360,800]}}],"nodes":[{nodes}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// The summary of a launch under `alerts:deny` on `fake`.
async fn launch_denying(fake: Arc<FakeDevice>) -> String {
    fake.install(&[(APP, "Chrome")]);
    let home = tempfile::tempdir().unwrap();
    let device: Arc<dyn Device> = fake.clone();
    let d = Daemon::new(
        Arc::new(OneDevice(device)),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    let p = json!({"action": {"kind": "launch", "app": "Chrome"}, "expect": ["alerts:deny"]});
    let r = d.call("s", "act", p).await.unwrap();
    r["summary"].as_str().unwrap().to_string()
}

/// A launch under `alerts:deny` that meets `questions` one after another, each closing at the `takes`th tap on it.
async fn denied(questions: &'static [&'static str], takes: usize) -> (String, usize) {
    let fake = Arc::new(FakeDevice::new(vec![asked(questions.first().copied())]));
    let taps: Arc<Mutex<usize>> = Arc::default();
    let count = taps.clone();
    fake.on_gesture(move |_| {
        let mut n = count.lock().unwrap();
        *n += 1;
        Some(vec![asked(questions.get(*n / takes).copied())])
    });
    let said = launch_denying(fake).await;
    let taps = *taps.lock().unwrap();
    (said, taps)
}

#[tokio::test(start_paused = true)]
async fn a_denial_whose_alert_closes_a_few_reads_late_is_still_counted() {
    for reads in 1..=30 {
        let question = Some("Use your location?");
        let fake = Arc::new(FakeDevice::new(vec![asked(question)]));
        let tapped = Mutex::new(false);
        fake.on_gesture(move |_| {
            let first = !std::mem::replace(&mut *tapped.lock().unwrap(), true);
            first.then(|| {
                let pressed = alert_with(question, "Allowing");
                std::iter::repeat_n(pressed, reads)
                    .chain([asked(None)])
                    .collect()
            })
        });
        let said = launch_denying(fake).await;
        assert!(
            said.contains("denied \"Don’t Allow\" (standing orders)") && !said.contains("still up"),
            "{reads} reads: {said}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_denial_is_counted_only_once_its_alert_has_closed() {
    let (said, taps) = denied(&["Use your location?", "Send you notifications?"], 2).await;
    assert!(
        said.contains("denied \"Don’t Allow\", \"Don’t Allow\" (standing orders)")
            && !said.contains("\"Don’t Allow\", \"Don’t Allow\", \"Don’t Allow\"")
            && !said.contains("still up"),
        "{said}"
    );
    assert_eq!(taps, 4, "{said}");
}

#[tokio::test(start_paused = true)]
async fn an_alert_that_stays_up_is_said_to_be_up_and_no_denial_is_claimed() {
    let (said, taps) = denied(&["Send you notifications?"], 100).await;
    assert!(
        said.contains("\"Send you notifications?\" is still up") && !said.contains("denied"),
        "{said}"
    );
    assert_eq!(taps, 3, "{said}");
}

#[tokio::test(start_paused = true)]
async fn orders_stop_after_three_dismissals_and_the_reply_says_they_ran_out() {
    let again = || vec!["No thanks"];
    let rig = rig(
        (&["Offer 1"], &["No thanks"]),
        vec![("No thanks", vec!["Another offer"], again())],
    );
    let r = rig.launch(&["dismiss:\"No thanks\""]).await.unwrap();
    assert_eq!(rig.taps(), 3, "{r}");
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.ends_with(
            "dismissed \"No thanks\", \"No thanks\", \"No thanks\" (standing orders) · orders ran out after 3"
        ),
        "{summary}"
    );
}

#[tokio::test(start_paused = true)]
async fn an_order_never_taps_what_the_guard_would_ask_the_human_about() {
    let rig = rig((&["Your cart"], &[PAY, "Back"]), vec![]);
    let e = rig
        .launch(&[&format!("dismiss:\"{PAY}\"")])
        .await
        .expect_err("the guard asks");
    assert_eq!(e.code, -32019, "{}", e.message);
    assert_eq!(rig.taps(), 0);
}

#[tokio::test(start_paused = true)]
async fn session_orders_are_set_listed_and_cleared_and_apply_to_every_call() {
    let rig = rig((&["Sign in"], &["Stay signed out", "Sign in"]), first_run());
    let set = rig
        .ok(
            "expect",
            json!({"set": ["dismiss:\"Stay signed out\"", "dismiss:\"No thanks\""]}),
        )
        .await;
    assert_eq!(
        set["orders"],
        json!(["dismiss:\"Stay signed out\"", "dismiss:\"No thanks\""])
    );
    let r = rig.launch(&[]).await.unwrap();
    assert_eq!(rig.taps(), 2, "{r}");
    let listed = rig.ok("expect", json!({})).await;
    assert_eq!(listed["orders"].as_array().unwrap().len(), 2);
    let cleared = rig.ok("expect", json!({"clear": true})).await;
    assert_eq!(cleared["orders"], json!([]));
}

#[tokio::test(start_paused = true)]
async fn a_bad_order_is_refused_before_anything_is_touched() {
    let rig = rig((&["Sign in"], &["Stay signed out"]), first_run());
    let e = rig
        .launch(&["dismiss"])
        .await
        .expect_err("a dismissal needs a label");
    assert!(e.message.contains("names no label"), "{}", e.message);
    assert_eq!(rig.taps(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_batch_carries_on_after_a_step_met_an_interruption() {
    let rig = rig(
        (&["Sign in"], &["Stay signed out", "Sign in"]),
        vec![
            ("Stay signed out", vec!["Search or type URL"], vec!["Menu"]),
            ("Menu", vec!["Menu open"], vec!["Settings"]),
        ],
    );
    let steps = json!([
        {"kind": "launch", "app": "Chrome"},
        {"kind": "tap", "target": {"text": "Menu"}}
    ]);
    let r = rig
        .ok(
            "batch",
            json!({"steps": steps, "expect": ["dismiss:\"Stay signed out\""]}),
        )
        .await;
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(
        r["steps"][0]["summary"],
        "launched Chrome · dismissed \"Stay signed out\" (standing orders)"
    );
    assert_eq!(rig.taps(), 2);
}

#[tokio::test(start_paused = true)]
async fn an_interruption_that_holds_the_next_steps_own_target_is_left_to_that_step() {
    let rig = rig(
        (&["Sign in"], &["Stay signed out", "Sign in"]),
        vec![("Stay signed out", vec!["Search or type URL"], vec!["Menu"])],
    );
    let steps = json!([
        {"kind": "launch", "app": "Chrome"},
        {"kind": "tap", "target": {"text": "Stay signed out"}}
    ]);
    let r = rig
        .ok(
            "batch",
            json!({"steps": steps, "expect": ["dismiss:\"Stay signed out\""]}),
        )
        .await;
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["steps"][0]["summary"], "launched Chrome");
    assert_eq!(rig.taps(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_command_line_gives_orders_to_one_call_and_prints_what_they_did() {
    let rig = rig((&["Sign in"], &["Stay signed out", "Sign in"]), first_run());
    let socket = rig.serve().await;
    let (ok, shown) = rig
        .cli(
            &socket,
            &[
                "launch",
                "Chrome",
                "--expect",
                "dismiss:\"Stay signed out\"",
                "--expect",
                "dismiss:\"No thanks\"",
            ],
        )
        .await;
    assert!(ok, "{shown}");
    assert!(
        shown.starts_with(
            "ok launched Chrome · dismissed \"Stay signed out\", \"No thanks\" (standing orders)"
        ),
        "{shown}"
    );
    assert_eq!(rig.taps(), 2);
    rig.back_to_the_first_screen();
    let (ok, shown) = rig
        .cli(
            &socket,
            &[
                "--json",
                "launch",
                "Chrome",
                "--expect",
                "dismiss:Stay signed out",
            ],
        )
        .await;
    assert!(ok, "{shown}");
    assert!(
        shown.contains("\"dismissed\":[{\"did\":\"dismissed\",\"label\":\"Stay signed out\"}]"),
        "{shown}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn orders_kept_for_the_session_are_saved_with_the_run_and_a_replay_meets_the_same_interruptions()
 {
    let rig = rig((&["Sign in"], &["Stay signed out", "Sign in"]), first_run());
    let socket = rig.serve().await;
    let (ok, shown) = rig
        .cli(
            &socket,
            &["expect", "dismiss:Stay signed out", "dismiss:No thanks"],
        )
        .await;
    assert!(ok, "{shown}");
    assert_eq!(
        shown,
        "ok standing orders set (2)\ndismiss:\"Stay signed out\"\ndismiss:\"No thanks\"\n"
    );
    let (ok, shown) = rig.cli(&socket, &["launch", "Chrome"]).await;
    assert!(ok && shown.contains("(standing orders)"), "{shown}");
    let file = rig._home.path().join("chrome.steps");
    let (ok, shown) = rig.cli(&socket, &["save", file.to_str().unwrap()]).await;
    assert!(ok, "{shown}");
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(
        saved.contains("\"expect\":[\"dismiss:\\\"Stay signed out\\\"\""),
        "{saved}"
    );
    let (ok, shown) = rig.cli(&socket, &["expect", "--clear"]).await;
    assert!(
        ok && shown.trim() == "ok standing orders cleared",
        "{shown}"
    );
    let (_, listed) = rig.cli(&socket, &["expect"]).await;
    assert_eq!(listed.trim(), "no standing orders");
    rig.back_to_the_first_screen();
    let before = rig.taps();
    let (ok, shown) = rig.cli(&socket, &["replay", file.to_str().unwrap()]).await;
    assert!(ok, "{shown}");
    assert_eq!(rig.taps() - before, 2, "{shown}");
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

fn late_rig(late: usize) -> Rig {
    late_rig_with(late, "No thanks")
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
async fn a_first_run_page_that_comes_up_after_the_launch_settled_is_dismissed_for_the_next_step() {
    let rig = late_rig(LATE);
    let r = rig.ok("batch", chain()).await;
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(
        r["steps"][0]["summary"],
        "launched Chrome · dismissed \"Stay signed out\" (standing orders)"
    );
    let second = r["steps"][1]["summary"].as_str().unwrap();
    assert!(
        second.starts_with("dismissed \"No thanks\" (standing orders), then tapped "),
        "{second}"
    );
    assert_eq!(
        r["steps"][1]["dismissed"],
        json!([{"label": "No thanks", "did": "dismissed"}])
    );
    assert_eq!(rig.taps(), 3);
}

#[tokio::test(start_paused = true)]
async fn a_chain_that_began_with_a_warm_launch_taps_no_label_when_its_target_is_missing() {
    let rig = rig((&["Article"], &["Share", "Menu"]), first_run());
    rig.fake.set_running(&[APP]);
    let r = rig.ok("batch", chain()).await;
    assert_eq!(r["ok"], false, "{r}");
    assert_eq!(r["steps"][0]["summary"], "launched Chrome");
    assert_eq!(rig.taps(), 0);
}

#[tokio::test(start_paused = true)]
async fn the_page_rule_ends_once_the_chain_found_its_next_target() {
    let rig = late_rig(0);
    let mut c = chain();
    c["steps"]
        .as_array_mut()
        .unwrap()
        .push(json!({"kind": "tap", "target": {"text": "Missing"}}));
    c["expect"]
        .as_array_mut()
        .unwrap()
        .push(json!("dismiss:\"Go\""));
    let r = rig.ok("batch", c).await;
    assert_eq!(r["ok"], false, "{r}");
    assert_eq!(r["failed"]["step"], 3, "{r}");
    assert_eq!(rig.taps(), 3);
}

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

fn spinner() -> RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"{APP}","bounds":[0,0,360,800]}}],"nodes":[{{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},{{"p":0,"w":1,"cls":"android.widget.ProgressBar","b":[150,380,210,440],"f":"vVe"}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_cold_app_still_on_its_spinner_after_the_launch_is_waited_for_at_the_next_step() {
    let rig = late_rig(0);
    let mut trees = vec![spinner(); 70];
    trees.push(screen(&["Sign in"], &["Stay signed out", "Sign in"]));
    rig.fake.set_trees(trees);
    let r = rig.ok("batch", chain()).await;
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["steps"][0]["summary"], "launched Chrome");
    let second = r["steps"][1]["summary"].as_str().unwrap();
    assert!(
        second.starts_with(
            "dismissed \"Stay signed out\", \"No thanks\" (standing orders), then tapped "
        ),
        "{second}"
    );
    assert_eq!(rig.taps(), 3);
}
