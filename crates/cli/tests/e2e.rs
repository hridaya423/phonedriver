//! End-to-end tests: the real CLI and daemon against the Android testbed, checked against the testbed's own event log.
//! Run with `ADB_SERVER_SOCKET=... PHONEDRIVER_TEST_DEVICE=android:emulator-5554 blaze test -p phonedriver --test all e2e:: -- --ignored`.

#![allow(dead_code)]

use crate::rig;

use rig::*;

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn a_secret_from_stdin_types_by_length_and_leaves_no_trace() {
    let rig = Rig::new().await;
    rig.tab("text").await;
    let els = elements(&rig);
    let field = find(&els, "secure_field", "password")["ref"]
        .as_str()
        .unwrap()
        .to_string();
    let out = rig
        .command()
        .args(["type", "--secret", "--into", &format!("@{field}")])
        .write_stdin("hunter2")
        .output()
        .unwrap();
    let shown =
        String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{shown}");
    assert!(
        shown.contains("verified") && !shown.contains("NOT verified"),
        "{shown}"
    );
    assert!(!shown.contains("hunter2"), "{shown}");
    let log = testbed::wait_for_log(&rig.adb, &rig.serial, 3000, |l| {
        l.iter()
            .any(|e| e["ev"] == "text" && e["field"] == "password" && e["len"] == 7)
    })
    .await;
    assert!(
        log.iter()
            .any(|e| e["field"] == "password" && e["len"] == 7),
        "{log:?}"
    );
    nothing_under_the_home_mentions(&rig, "hunter2");
}

async fn display_px(rig: &Rig) -> (f64, f64, f64) {
    let wm = |what: &'static str| {
        let adb = rig.adb.clone();
        let serial = rig.serial.clone();
        async move {
            adb.shell(&serial, &format!("wm {what}"))
                .await
                .unwrap()
                .stdout_text()
        }
    };
    let (size, density) = (wm("size").await, wm("density").await);
    let last = |text: &str| {
        text.lines()
            .rfind(|l| l.contains(':'))
            .unwrap()
            .split(':')
            .nth(1)
            .unwrap()
            .trim()
            .to_string()
    };
    let size = last(&size);
    let (w, h) = size.split_once('x').unwrap();
    (
        w.parse().unwrap(),
        h.parse().unwrap(),
        last(&density).parse::<f64>().unwrap() / 160.0,
    )
}
