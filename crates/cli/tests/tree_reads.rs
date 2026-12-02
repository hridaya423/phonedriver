use std::sync::Arc;

use phonedriver_core::testing::FakeDevice;
use serde_json::{Value, json};

use crate::fakes::tree;
use crate::watch::{Served, served};

async fn device() -> (Arc<FakeDevice>, Served) {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One", "Two"])]));
    fake.install(&[("com.android.calculator2", "Calculator")]);
    let s = served(fake.clone()).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    fake.reads_that_may_rest();
    (fake, s)
}

#[tokio::test]
async fn only_the_tree_reads_of_a_call_that_looks_may_rest_on_an_earlier_walk() {
    let (fake, s) = device().await;
    let looking = [
        ("snapshot", json!({})),
        ("find", json!({"text": "One"})),
        (
            "wait",
            json!({"condition": {"appears": {"text": "Two"}}, "timeout_ms": 500}),
        ),
    ];
    let acting = [
        json!({"kind": "tap", "target": {"text": "Two"}}),
        json!({"kind": "type", "text": "x"}),
        json!({"kind": "scroll", "direction": "down"}),
        json!({"kind": "press", "key": "back"}),
        json!({"kind": "launch", "app": "Calculator"}),
    ];
    for (method, params) in looking.iter().cloned() {
        s.daemon.call("agent", method, params).await.unwrap();
        let reads = fake.reads_that_may_rest();
        assert!(
            !reads.is_empty() && reads.iter().all(|r| *r),
            "{method}: {reads:?}"
        );
    }
    for action in acting {
        let _ = s
            .daemon
            .call("agent", "act", json!({"action": action}))
            .await;
        let reads = fake.reads_that_may_rest();
        assert!(
            !reads.is_empty() && reads.iter().all(|r| !*r),
            "{action}: {reads:?}"
        );
        s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
        assert!(
            fake.reads_that_may_rest().iter().all(|r| *r),
            "after {action}"
        );
    }
    let tap = json!({"kind": "tap", "target": {"text": "Two"}});
    let _ = s
        .daemon
        .call(
            "agent",
            "batch",
            json!({"steps": [{"kind": "tap", "target": tap["target"]}]}),
        )
        .await;
    let reads = fake.reads_that_may_rest();
    assert!(
        !reads.is_empty() && reads.iter().all(|r| !*r),
        "batch: {reads:?}"
    );
}

fn trace(home: &std::path::Path) -> Vec<Value> {
    std::fs::read_dir(home.join("traces"))
        .unwrap()
        .flat_map(|f| {
            std::fs::read_to_string(f.unwrap().path())
                .unwrap_or_default()
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect::<Vec<Value>>()
        })
        .collect()
}

#[tokio::test]
async fn what_a_read_learned_about_the_device_is_said_once_in_the_trace_and_why_never_in_a_reply() {
    let (fake, s) = device().await;
    let line = "dev.x changed its screen unannounced";
    fake.remark(line);
    let first = s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    let second = s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    for reply in [&first, &second] {
        assert!(!reply.to_string().contains(line), "{reply}");
    }
    let said: Vec<Value> = trace(s.home())
        .into_iter()
        .filter(|l| !l["remarks"].is_null())
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0]["remarks"], json!([line]));
    let why = s.daemon.call("person", "why", json!({})).await.unwrap();
    let kept: Vec<&Value> = why["calls"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| !c["remarks"].is_null())
        .collect();
    assert_eq!(kept.len(), 1, "{why}");
    let told = phonedriver::why::report(&why);
    assert_eq!(told.matches(line).count(), 1, "{told}");
}
