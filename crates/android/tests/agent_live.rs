use crate::support;

use std::time::Duration;

use serde_json::{Value, json};
use support::agent::{self, RawControl};
use support::testbed;
use tokio::io::AsyncReadExt;

const UNICODE: &str = "héllo 世界 مرحبا 👋🏽";

async fn start() -> (
    agent::RawAgent,
    RawControl,
    tokio::sync::MutexGuard<'static, ()>,
) {
    let guard = agent::exclusive().await;
    let (adb, serial) = (support::adb(), support::serial());
    testbed::ensure_installed(&adb, &serial).await;
    let raw = agent::launch(&adb, &serial).await;
    let control = raw.control().await;
    (raw, control, guard)
}

fn px(v: &Value) -> Vec<i64> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_i64().unwrap())
        .collect()
}

async fn find_node(c: &mut RawControl, id_suffix: &str) -> Value {
    for _ in 0..40 {
        let tree = c.ok(json!({"op":"tree"})).await;
        if let Some(n) = tree["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["id"].as_str().is_some_and(|i| i.ends_with(id_suffix)))
        {
            return n.clone();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("no node with id ending {id_suffix}");
}

fn center(node: &Value) -> (i64, i64) {
    let b = px(&node["b"]);
    ((b[0] + b[2]) / 2, (b[1] + b[3]) / 2)
}

async fn tap(c: &mut RawControl, x: i64, y: i64) {
    c.ok(json!({"op":"gesture","pointers":[{"id":0,"path":[
        {"x":x,"y":y,"t_ms":0},{"x":x,"y":y,"t_ms":50}]}]}))
        .await;
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn a_newer_hello_with_the_token_takes_the_lane_and_a_hello_with_another_token_does_not() {
    let (raw, mut held, _g) = start().await;
    let rounds: u32 = std::env::var("PHONEDRIVER_LANE_ROUNDS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(50);
    let mut refused = 0;
    let mut pictures = vec![raw.video().await];
    for round in 0..rounds {
        let mut next = raw.control().await;
        if next.hello["ok"] != true {
            refused += 1;
            eprintln!("round {round}: {}", next.hello);
            continue;
        }
        let ended = tokio::time::timeout(Duration::from_secs(2), async {
            while agent::read_frame(&mut held.stream).await.is_ok() {}
        })
        .await;
        assert!(
            ended.is_ok(),
            "round {round}: the old connection stayed open"
        );
        next.ok(json!({"op":"tree"})).await;
        let mut video = raw.video().await;
        let mut header = [0u8; 12];
        let first =
            tokio::time::timeout(Duration::from_secs(10), video.read_exact(&mut header)).await;
        assert!(
            matches!(first, Ok(Ok(_))),
            "round {round}: the newer video stream got nothing while an older one was held: {first:?}"
        );
        held = next;
        pictures.push(video);
    }
    eprintln!("lane taken in {} of {rounds} rounds", rounds - refused);
    assert_eq!(refused, 0, "{refused} of {rounds} hellos were refused");

    let mut other = raw.adb.open_abstract(&raw.serial, &raw.name).await.unwrap();
    tokio::io::AsyncWriteExt::write_all(&mut other, b"C")
        .await
        .unwrap();
    agent::write_frame(
        &mut other,
        &json!({"id":0,"op":"hello","version":agent::VERSION,"token":"not this daemon's"}),
    )
    .await;
    let mut buf = [0u8; 1];
    let n = tokio::time::timeout(Duration::from_secs(2), other.read(&mut buf))
        .await
        .expect("agent must close the stream")
        .unwrap_or(0);
    assert_eq!(n, 0, "no reply to another token");
    held.ok(json!({"op":"tree"})).await;
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn tap_gesture_lands_within_one_pixel_and_two_pointers_both_log() {
    let (raw, mut c, _g) = start().await;
    let density = c.hello["density"].as_f64().unwrap();
    testbed::open_tab(&raw.adb, &raw.serial, "taps").await;
    let b17 = find_node(&mut c, ":id/b17").await;
    let tree = c.ok(json!({"op":"tree","fresh":true})).await;
    let nodes = tree["nodes"].as_array().unwrap();
    let mut rows = Vec::new();
    for (at, node) in nodes.iter().enumerate() {
        let Some(button) = node["id"]
            .as_str()
            .and_then(|id| id.split_once(":id/b"))
            .and_then(|(_, suffix)| suffix.parse::<usize>().ok())
        else {
            continue;
        };
        assert_eq!(button, rows.len());
        let parent = node["p"].as_u64().unwrap() as usize;
        assert!(parent < at);
        assert_eq!(nodes[parent]["w"], node["w"]);
        assert_eq!(nodes[parent]["cls"], "android.widget.LinearLayout");
        rows.push(parent);
    }
    assert_eq!(rows.len(), 24);
    assert!(rows.chunks(4).all(|row| row.iter().all(|p| *p == row[0])));
    rows.dedup();
    assert_eq!(rows.len(), 6);
    assert!(rows.windows(2).all(|pair| pair[0] < pair[1]));
    let (x, y) = center(&b17);
    testbed::clear_log(&raw.adb, &raw.serial).await;
    tap(&mut c, x, y).await;
    let log = testbed::wait_for_log(&raw.adb, &raw.serial, 2000, |l| {
        l.iter().any(|e| e["ev"] == "tap")
    })
    .await;
    let taps: Vec<_> = log.iter().filter(|e| e["ev"] == "tap").collect();
    assert_eq!(taps.len(), 1, "{log:?}");
    assert_eq!(taps[0]["id"], "b17");
    assert!((taps[0]["x_dp"].as_f64().unwrap() * density - x as f64).abs() <= 1.0);
    assert!((taps[0]["y_dp"].as_f64().unwrap() * density - y as f64).abs() <= 1.0);

    testbed::open_tab(&raw.adb, &raw.serial, "gestures").await;
    find_node(&mut c, ":id/gesture_surface").await;
    testbed::clear_log(&raw.adb, &raw.serial).await;
    let (w, h) = (
        c.hello["display"]["w"].as_i64().unwrap(),
        c.hello["display"]["h"].as_i64().unwrap(),
    );
    let (cx, cy) = (w / 2, h / 2);
    c.ok(json!({"op":"gesture","pointers":[
        {"id":0,"path":[{"x":cx-100,"y":cy,"t_ms":0},{"x":cx-200,"y":cy,"t_ms":100},{"x":cx-200,"y":cy,"t_ms":150}]},
        {"id":1,"path":[{"x":cx+100,"y":cy,"t_ms":0},{"x":cx+200,"y":cy,"t_ms":100},{"x":cx+200,"y":cy,"t_ms":150}]}]}))
        .await;
    let log = testbed::wait_for_log(&raw.adb, &raw.serial, 2000, |l| {
        l.iter()
            .filter(|e| e["ev"] == "touch" && e["action"] == "UP")
            .count()
            >= 1
    })
    .await;
    let two = log
        .iter()
        .filter(|e| e["ev"] == "touch")
        .filter_map(|e| e["ptrs"].as_array())
        .find(|p| p.len() == 2)
        .unwrap_or_else(|| panic!("no two-pointer event in {log:?}"));
    let ids: Vec<i64> = two.iter().map(|p| p["id"].as_i64().unwrap()).collect();
    assert!(ids.contains(&0) && ids.contains(&1), "{ids:?}");
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn paste_types_unicode_exactly_and_restores_the_clipboard() {
    let (raw, mut c, _g) = start().await;
    testbed::open_tab(&raw.adb, &raw.serial, "text").await;
    let plain = find_node(&mut c, ":id/plain").await;
    let (x, y) = center(&plain);
    tap(&mut c, x, y).await;
    c.ok(json!({"op":"clipboard_set","text":"OLD-CLIP"})).await;
    testbed::clear_log(&raw.adb, &raw.serial).await;
    c.ok(json!({"op":"text","mode":"paste","text":UNICODE}))
        .await;
    let log = testbed::wait_for_log(&raw.adb, &raw.serial, 2000, |l| {
        l.iter().any(|e| e["ev"] == "text" && e["value"] == UNICODE)
    })
    .await;
    assert!(
        log.iter()
            .any(|e| e["ev"] == "text" && e["field"] == "plain" && e["value"] == UNICODE),
        "{log:?}"
    );
    let clip = c.ok(json!({"op":"clipboard_get"})).await;
    assert_eq!(clip["text"], "OLD-CLIP");
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn set_and_keys_modes_type_and_keys_reports_unmappable_characters() {
    let (raw, mut c, _g) = start().await;
    testbed::open_tab(&raw.adb, &raw.serial, "text").await;
    let plain = find_node(&mut c, ":id/plain").await;
    let (x, y) = center(&plain);
    tap(&mut c, x, y).await;
    for _ in 0..30 {
        if c.ok(json!({"op":"state"})).await["ime_visible"] == true {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    testbed::clear_log(&raw.adb, &raw.serial).await;
    c.ok(json!({"op":"text","mode":"keys","text":"hello"}))
        .await;
    let log = testbed::wait_for_log(&raw.adb, &raw.serial, 2000, |l| {
        l.iter().any(|e| e["ev"] == "text" && e["value"] == "hello")
    })
    .await;
    assert!(log.iter().any(|e| e["value"] == "hello"), "{log:?}");

    let bad = c
        .request(json!({"op":"text","mode":"keys","text":"hé"}))
        .await;
    assert_eq!(bad["ok"], false);
    assert!(
        bad["error"]
            .as_str()
            .unwrap()
            .contains("unmappable character U+E9"),
        "{bad}"
    );

    testbed::clear_log(&raw.adb, &raw.serial).await;
    c.ok(json!({"op":"text","mode":"set","text":UNICODE})).await;
    let log = testbed::wait_for_log(&raw.adb, &raw.serial, 2000, |l| {
        l.iter().any(|e| e["ev"] == "text" && e["value"] == UNICODE)
    })
    .await;
    assert!(log.iter().any(|e| e["value"] == UNICODE), "{log:?}");
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn state_reports_the_screen_off_after_sleep_and_on_after_wake() {
    let (_raw, mut c, _g) = start().await;
    assert_eq!(c.ok(json!({"op":"state"})).await["screen_on"], true);
    c.ok(json!({"op":"key","keycode":223})).await;
    let mut off = c.ok(json!({"op":"state"})).await["screen_on"].clone();
    for _ in 0..20 {
        if off == false {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        off = c.ok(json!({"op":"state"})).await["screen_on"].clone();
    }
    c.ok(json!({"op":"wake"})).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let on = c.ok(json!({"op":"state"})).await;
    assert_eq!(off, false);
    assert_eq!(on["screen_on"], true);
    assert!(
        on["ime_visible"].is_boolean()
            && on["locked"].is_boolean()
            && on["secure_keyguard"].is_boolean()
    );
}

async fn focused_window(raw: &agent::RawAgent) -> String {
    let out = raw
        .adb
        .shell(&raw.serial, "dumpsys window | grep mCurrentFocus")
        .await
        .unwrap();
    out.stdout_text().trim().to_string()
}

fn is_shade(focus: &str) -> bool {
    focus.contains("NotificationShade") || focus.contains("StatusBar")
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE with su"]
async fn the_shade_kick_leaves_the_shade_closed_when_system_ui_stalls() {
    let (raw, mut c, _g) = start().await;
    let sh = |cmd: String| {
        let adb = raw.adb.clone();
        let serial = raw.serial.clone();
        async move { adb.shell(&serial, &cmd).await.unwrap().stdout_text() }
    };
    testbed::open_tab(&raw.adb, &raw.serial, "hollow").await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    sh("logcat -b events -c".into()).await;
    c.ok(json!({"op":"wake"})).await;
    let pid = sh("pidof com.android.systemui".into())
        .await
        .trim()
        .to_string();
    sh(format!("su 0 kill -STOP {pid}")).await;
    let resume = async {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        sh(format!("su 0 kill -CONT {pid}")).await;
    };
    let (tree, ()) = tokio::join!(c.ok(json!({"op":"tree"})), resume);
    let mut seen = Vec::new();
    for _ in 0..10 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        seen.push(focused_window(&raw).await);
    }
    let revealed = sh("logcat -b events -d -s notification_panel_revealed".into()).await;
    sh("cmd statusbar collapse".into()).await;
    assert!(
        revealed.contains("notification_panel_revealed"),
        "the hollow tab did not trigger the kick; tree: {}",
        tree
    );
    assert!(
        !is_shade(seen.last().unwrap()),
        "the shade was left open: {seen:#?}"
    );
}

/// A reset of the adb connection ends the agent. One that ended with a finger down left Android holding that finger,
/// and it refused the touches that came after as an inconsistent event (emulator, API 37).
#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn a_finger_left_down_by_an_ended_agent_is_lifted_by_the_next_one() {
    fingers_left_down_are_lifted("true").await;
}

/// Kills the agent with one finger down and then with two, runs `then` on the device, and expects the next agent's tap
/// to land.
async fn fingers_left_down_are_lifted(then: &str) {
    let (mut raw, mut c, _g) = start().await;
    let (adb, serial) = (raw.adb.clone(), raw.serial.clone());
    for fingers in [1, 2] {
        testbed::open_tab(&adb, &serial, "gestures").await;
        find_node(&mut c, ":id/gesture_surface").await;
        testbed::clear_log(&adb, &serial).await;
        let (w, h) = (
            c.hello["display"]["w"].as_i64().unwrap(),
            c.hello["display"]["h"].as_i64().unwrap(),
        );
        let held: Vec<_> = (0..fingers)
            .map(|id| {
                let x = w / 3 * (id + 1);
                json!({"id":id,"path":[{"x":x,"y":h/2,"t_ms":0},{"x":x,"y":h/2,"t_ms":8000}]})
            })
            .collect();
        agent::write_frame(
            &mut c.stream,
            &json!({"id":99,"op":"gesture","pointers":held}),
        )
        .await;
        testbed::wait_for_log(&adb, &serial, 5000, |l| {
            l.iter().any(|e| {
                e["ev"] == "touch"
                    && e["ptrs"]
                        .as_array()
                        .is_some_and(|p| p.len() == fingers as usize)
            })
        })
        .await;
        adb.shell(&serial, "pkill -9 -f 'dev.phonedriver.agent.[M]ain'")
            .await
            .unwrap();
        drop((c, raw));
        tokio::time::sleep(Duration::from_millis(1500)).await;
        adb.shell(&serial, then).await.unwrap();

        raw = agent::launch(&adb, &serial).await;
        c = raw.control().await;
        testbed::open_tab(&adb, &serial, "taps").await;
        let b17 = find_node(&mut c, ":id/b17").await;
        let (x, y) = center(&b17);
        testbed::clear_log(&adb, &serial).await;
        tap(&mut c, x, y).await;
        let log =
            testbed::wait_for_log(&adb, &serial, 3000, |l| l.iter().any(|e| e["ev"] == "tap"))
                .await;
        assert!(
            log.iter().any(|e| e["ev"] == "tap" && e["id"] == "b17"),
            "after {fingers} fingers were left down: {log:?}"
        );
    }
}

/// The power service's last user activity on the phone's own screen, in ms of uptime, counting activity that leaves the
/// screen's brightness as it is.
async fn last_user_activity(raw: &agent::RawAgent) -> u64 {
    let out = raw.adb.shell(&raw.serial, "dumpsys power").await.unwrap();
    out.stdout_text()
        .lines()
        .filter_map(|l| {
            let l = l.trim();
            ["lastUserActivityTime", "mLastUserActivityTime"]
                .iter()
                .find_map(|k| l.strip_prefix(k))
                .map(|rest| rest.strip_prefix("NoChangeLights").unwrap_or(rest))
                .and_then(|rest| rest.strip_prefix('='))
        })
        .filter_map(|v| v.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok())
        .max()
        .expect("dumpsys power names the last user activity")
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE, unlocked with its screen on"]
async fn a_phone_in_use_has_its_screen_timeout_reset_every_ten_seconds() {
    let _g = agent::exclusive().await;
    let raw = agent::launch(&support::adb(), &support::serial()).await;
    let mut c = raw.control().await;
    let state = c.ok(json!({"op":"state"})).await;
    assert!(
        state["screen_on"] == true && state["locked"] == false,
        "needs an unlocked phone with its screen on: {state}"
    );
    let before = last_user_activity(&raw).await;
    tokio::time::sleep(Duration::from_secs(12)).await;
    let after = last_user_activity(&raw).await;
    assert!(
        after > before,
        "no user activity in 12 s with a host connected: {before} then {after}"
    );
}
