use std::sync::Arc;

use phonedriver_core::testing::FakeDevice;
use serde_json::json;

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
