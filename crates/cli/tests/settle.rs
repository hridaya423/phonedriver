//! Task 3.1: settle on real signals, against the testbed's Settle and Busy tabs.

#![allow(dead_code)]

use crate::rig;

use std::time::Duration;

use rig::*;

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn a_screen_that_opens_700_ms_after_the_tap_is_in_the_reply_with_a_wider_first_change_window()
{
    let rig = Rig::new().await;
    rig.tab("settle").await;
    let r = rig.json(&["--expect-change", "1500", "tap", "Slow open"]);
    assert_eq!(r["changed"], true, "{r}");
    assert_eq!(r["observation"]["kind"], "full", "{r}");
    assert!(
        r["observation"]["text"]
            .as_str()
            .unwrap()
            .contains("Second screen"),
        "{r}"
    );
    assert_eq!(r["settled"], true, "{r}");
    rig.tab("settle").await;
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn a_ticker_does_not_keep_the_busy_tab_from_settling() {
    let rig = Rig::new().await;
    rig.tab("busy").await;
    rig.ok(&["snapshot"]);
    tokio::time::sleep(Duration::from_millis(400)).await;
    let r = rig.json(&["snapshot"]);
    let text = r["text"].as_str().unwrap();
    assert!(text.contains("Spinning"), "{text}");
    assert_eq!(r["settled"], true, "{text}");
    assert!(r["settle_ms"].as_u64().unwrap() < 300, "{text}");
    assert_eq!(r["loading"], true, "{text}");
    assert!(text.lines().nth(1).unwrap().contains("loading"), "{text}");
}
