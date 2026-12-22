//! An Android reply is made from the screen's content (decision D1356): what it holds when the app answers late, in
//! parts, behind a spinner or not at all, on a device that sends no frame of any of it.

use crate::fakes::OneDevice;

use std::sync::Arc;
use std::time::Duration;

use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::FakeDevice;
use serde_json::{Value, json};

const EMULATOR: &str = "android:emulator-5554";

fn page(window: i32, spinner: bool, rows: &[&str]) -> RawTree {
    let mut nodes = vec![json!({
        "p": -1, "w": window, "cls": "android.widget.FrameLayout", "b": [0, 0, 360, 800], "f": "vVe",
    })];
    if spinner {
        nodes.push(json!({
            "p": 0, "w": window, "cls": "android.widget.ProgressBar", "b": [150, 700, 210, 760], "f": "vVe",
        }));
    }
    for (i, name) in rows.iter().enumerate() {
        let top = 60 + 60 * i as i32;
        nodes.push(json!({
            "p": 0, "w": window, "cls": "android.widget.Button", "text": name,
            "b": [0, top, 360, top + 50], "f": "vVe", "a": ["tap"],
        }));
    }
    let whole = json!({
        "windows": [{"id": window, "type": "application", "package": "com.example", "bounds": [0, 0, 360, 800]}],
        "nodes": nodes,
    });
    RawTree::from_android_json(&whole.to_string(), Scale { density: 1.0 }).unwrap()
}

const HOME: &[&str] = &["Open", "Two", "Three", "Four"];

async fn tapped(shows: Vec<(u64, RawTree)>, call: &str, params: Value) -> Value {
    let fake = Arc::new(FakeDevice::new(vec![page(1, false, HOME)]).with_id(EMULATOR));
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(OneDevice(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    d.call("default", "snapshot", json!({})).await.unwrap();
    fake.stall_trees(Duration::from_millis(15));
    let device = Arc::downgrade(&fake);
    fake.on_gesture(move |_| {
        let (device, shows) = (device.clone(), shows.clone());
        tokio::spawn(async move {
            let began = tokio::time::Instant::now();
            for (at, tree) in shows {
                tokio::time::sleep_until(began + Duration::from_millis(at)).await;
                if let Some(device) = device.upgrade() {
                    device.set_tree(tree);
                }
            }
        });
        None
    });
    d.call("default", call, params).await.unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_reply_holds_the_whole_answer_and_waits_no_longer_than_it_must() {
    let rows = ["Five", "Six", "Seven", "Last"];
    let part = || page(2, false, &rows[..3]);
    let done = || page(2, false, &rows);
    let loading = || page(2, true, &rows[..3]);
    for (what, shows, says, within) in [
        (
            "in place",
            vec![(30, page(1, false, &["Opened", "Two", "Three", "Four"]))],
            "Opened",
            30..=130,
        ),
        ("a new page", vec![(200, done())], "Last", 200..=400),
        (
            "a page in two parts",
            vec![(100, part()), (170, done())],
            "Last",
            170..=370,
        ),
        (
            "a page behind a spinner",
            vec![(100, loading()), (900, done())],
            "Last",
            900..=1100,
        ),
        (
            "a spinner that stays",
            vec![(100, page(2, true, &rows))],
            "Last",
            1100..=1300,
        ),
        ("no answer", vec![], "", 500..=2000),
    ] {
        let tap = json!({"action": {"kind": "tap", "target": {"text": "Open"}}});
        let r = tapped(shows, "act", tap).await;
        let ms = r["settle_ms"].as_u64().unwrap();
        assert!(
            within.contains(&ms),
            "{what}: {ms} ms, wanted {within:?}: {r}"
        );
        assert_eq!(r["changed"], !says.is_empty(), "{what}: {r}");
        assert!(
            r["observation"]["text"].as_str().unwrap().contains(says),
            "{what}: {r}"
        );
    }
}
