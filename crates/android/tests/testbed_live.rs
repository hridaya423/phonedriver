use crate::support;

use support::testbed;

#[test]
fn parse_log_keeps_only_json_lines() {
    let log = testbed::parse_log(
        "{\"ev\":\"tap\",\"id\":\"b1\"}\n--------- beginning of main\nnoise\n{\"ev\":\"tab\"}\n",
    );
    assert_eq!(log.len(), 2);
    assert_eq!(log[0]["id"], "b1");
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn every_tab_logs_its_selection() {
    let (adb, serial) = (support::adb(), support::serial());
    testbed::install(&adb, &serial).await;
    for tab in [
        "taps", "text", "list", "gestures", "busy", "secure", "dialogs", "web",
    ] {
        testbed::clear_log(&adb, &serial).await;
        testbed::open_tab(&adb, &serial, tab).await;
        let shown =
            |l: &[serde_json::Value]| l.iter().any(|e| e["ev"] == "tab" && e["name"] == tab);
        // The first WebView of a freshly booted guest loads before the tab is logged: 4.9 s on API 33.
        let log = testbed::wait_for_log(&adb, &serial, 20_000, shown).await;
        assert!(shown(&log), "{tab}: {log:?}");
    }
}
