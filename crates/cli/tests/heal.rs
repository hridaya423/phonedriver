use std::sync::Arc;

use crate::fakes::OneDevice;
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::Device;
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};

fn grid(row: &[(&str, &str)]) -> RawTree {
    let buttons: Vec<String> = row
        .iter()
        .enumerate()
        .map(|(i, (class, text))| {
            let left = 90 * i;
            format!(
                r#"{{"p":1,"w":1,"cls":"android.widget.{class}","text":"{text}","b":[{left},100,{},160],"f":"vVe","a":["tap"]}}"#,
                left + 90
            )
        })
        .collect();
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.LinearLayout","b":[0,100,360,160],"f":"vV"}},{}]}}"#,
        buttons.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn row(texts: &[&str]) -> RawTree {
    let all: Vec<(&str, &str)> = texts.iter().map(|t| ("Button", *t)).collect();
    grid(&all)
}

struct Rig {
    d: Arc<Daemon>,
    fake: Arc<FakeDevice>,
    _home: tempfile::TempDir,
}

fn rig(tree: RawTree) -> Rig {
    let fake = Arc::new(FakeDevice::new(vec![tree]));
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
        _home: home,
    }
}

impl Rig {
    async fn heal(&self, text: &str, near: Value) -> Result<Value, RpcError> {
        self.d
            .call(
                "s",
                "heal",
                json!({"target": {"text": text, "role": "button"}, "near": near}),
            )
            .await
    }
}

fn near_b7() -> Value {
    json!({"role": "button", "i": 3, "before": "b6", "after": null,
           "siblings": ["b4", "b5", "b6", "b7"]})
}

#[tokio::test(start_paused = true)]
async fn a_tap_is_saved_with_where_its_control_sat_between_its_neighbours() {
    let r = rig(row(&["b4", "b5", "b6", "b7"]));
    r.d.call("s", "snapshot", json!({})).await.unwrap();
    r.d.call(
        "s",
        "act",
        json!({"action": {"kind": "tap", "target": {"text": "b7"}}}),
    )
    .await
    .unwrap();
    let saved = r.d.call("s", "journal", json!({})).await.unwrap();
    assert_eq!(saved["steps"][0]["near"], near_b7(), "{saved}");
}

#[tokio::test(start_paused = true)]
async fn a_control_that_is_still_there_is_left_alone() {
    let r = rig(row(&["b4", "b5", "b6", "b7"]));
    let got = r.heal("b7", near_b7()).await.unwrap();
    assert_eq!(got["status"], "same");
}

#[tokio::test(start_paused = true)]
async fn a_control_renamed_in_its_place_is_found_and_the_reply_says_why() {
    let r = rig(row(&["b4", "b5", "b6", "Seven"]));
    let got = r.heal("b7", near_b7()).await.unwrap();
    assert_eq!(got["status"], "healed", "{got}");
    assert_eq!(got["target"]["text"], "Seven", "{got}");
    let why = got["why"].as_str().unwrap();
    assert!(
        why.contains("\"b7\" is gone")
            && why.contains("\"Seven\"")
            && why.contains("between \"b6\" and the edge"),
        "{why}"
    );
    assert_eq!(got["near"]["before"], "b6");
}

#[tokio::test(start_paused = true)]
async fn a_control_that_became_another_kind_is_refused_whether_or_not_it_kept_its_name() {
    let kept = rig(grid(&[
        ("Button", "b4"),
        ("Button", "b5"),
        ("Button", "b6"),
        ("Switch", "b7"),
    ]));
    let e = kept
        .d
        .call(
            "s",
            "heal",
            json!({"target": {"text": "b7"}, "near": near_b7()}),
        )
        .await
        .unwrap_err();
    assert!(e.message.contains("where it was a button"), "{}", e.message);
    let renamed = rig(grid(&[
        ("Button", "b4"),
        ("Button", "b5"),
        ("Button", "b6"),
        ("Switch", "Seven"),
    ]));
    let e = renamed.heal("b7", near_b7()).await.unwrap_err();
    assert!(
        e.message.contains("no button sits between"),
        "{}",
        e.message
    );
}

#[tokio::test(start_paused = true)]
async fn a_removed_control_a_moved_one_and_a_twin_are_refused() {
    let gone = rig(row(&["b4", "b5", "b6"]));
    let e = gone.heal("b7", near_b7()).await.unwrap_err();
    assert!(e.message.starts_with("\"b7\" is gone"), "{}", e.message);
    let moved = rig(row(&["b4", "Seven", "b5", "b6"]));
    let e = moved.heal("b7", near_b7()).await.unwrap_err();
    assert!(
        e.message.contains("no button sits between"),
        "{}",
        e.message
    );
    let twin = rig(row(&["b7", "b5", "b6", "b7"]));
    let e = twin.heal("b7", near_b7()).await.unwrap_err();
    assert!(e.message.contains("does not choose"), "{}", e.message);
}

#[tokio::test(start_paused = true)]
async fn a_control_the_saved_screen_had_elsewhere_is_another_control_even_where_the_old_one_sat() {
    let near = json!({"role": "button", "i": 1, "before": "b6", "after": "b8",
                      "siblings": ["b6", "b7", "b8", "b20"]});
    let renamed = rig(row(&["b6", "Seven", "b8", "b20"]));
    assert_eq!(
        renamed.heal("b7", near.clone()).await.unwrap()["target"]["text"],
        "Seven"
    );
    let moved = rig(row(&["b6", "b20", "b8", "Seven"]));
    let e = moved.heal("b7", near).await.unwrap_err();
    assert!(
        e.message.contains("\"b20\"") && e.message.contains("elsewhere"),
        "{}",
        e.message
    );
}

#[tokio::test(start_paused = true)]
async fn a_control_that_spends_or_deletes_is_never_rebound_to_or_from() {
    let onto = rig(row(&["b4", "b5", "b6", "Pay now"]));
    let e = onto.heal("b7", near_b7()).await.unwrap_err();
    assert!(e.message.contains("spends or deletes"), "{}", e.message);
    let from = rig(row(&["b4", "b5", "b6", "Buy"]));
    let e = from
        .heal(
            "Pay now",
            json!({"role": "button", "i": 3, "before": "b6", "after": null}),
        )
        .await
        .unwrap_err();
    assert!(e.message.contains("spends or deletes"), "{}", e.message);
    let _ = &from.fake;
}

/// A target a run fills from `--var` is the caller's word for what to tap, and what stood where the saved value had is
/// not it.
#[tokio::test(flavor = "multi_thread")]
async fn a_target_filled_from_a_variable_is_never_healed_to_another_control() {
    for (target, heals) in [("{{plan}}", false), ("b7", true)] {
        let fake = Arc::new(FakeDevice::new(vec![row(&["b4", "b5", "b6", "Starter"])]));
        let device: Arc<dyn Device> = fake.clone();
        let (home, socket) = crate::replay::served_from(Arc::new(OneDevice(device))).await;
        let file = home.path().join("plan.steps");
        let steps = json!({"method": "act",
            "params": {"action": {"kind": "tap", "target": {"text": target, "role": "button"}}},
            "near": near_b7()})
        .to_string()
            + "\n";
        std::fs::write(&file, &steps).unwrap();
        let mut args = vec!["replay", file.to_str().unwrap(), "--heal", "--write"];
        if !heals {
            args.extend(["--var", "plan=Platinum"]);
        }
        let (ok, shown) = crate::replay::run(&home, &socket, &args).await;
        let tapped = fake.calls().iter().any(|c| matches!(c, Call::Gesture(_)));
        assert_eq!((ok, tapped), (heals, heals), "{target}: {shown}");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap() != steps,
            heals,
            "{target}: {shown}"
        );
    }
}

async fn heal_on(id: &str) -> Result<Value, RpcError> {
    let fake = Arc::new(FakeDevice::new(vec![row(&["b4", "b5", "b6", "Seven"])]).with_id(id));
    let home = tempfile::tempdir().unwrap();
    let device: Arc<dyn Device> = fake;
    let d = Daemon::new(
        Arc::new(OneDevice(device)),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    d.call(
        "s",
        "heal",
        json!({"target": {"text": "b7"}, "near": near_b7()}),
    )
    .await
}

#[tokio::test(start_paused = true)]
async fn a_simulator_heals_as_android_does_and_an_iphone_is_refused_with_the_reason() {
    let got = heal_on("sim:ABCD").await.unwrap();
    assert_eq!(got["status"], "healed", "{got}");
    let e = heal_on("ios:ABCD").await.unwrap_err();
    assert!(
        e.message.contains("not yet on an iPhone or iPad"),
        "{}",
        e.message
    );
}
