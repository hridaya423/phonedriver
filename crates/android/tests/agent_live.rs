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
async fn main_and_control_hello_token_and_unknown_op() {
    let (raw, mut control, _g) = start().await;
    assert_eq!(control.hello["ok"], true, "{}", control.hello);
    assert!(control.hello["api"].as_i64().unwrap() >= 26);
    assert!(control.hello["display"]["w"].as_i64().unwrap() > 0);
    assert!(control.hello["display"]["h"].as_i64().unwrap() > 0);
    assert!(control.hello["density"].as_f64().unwrap() > 0.5);

    let mut wrong = raw.adb.open_abstract(&raw.serial, &raw.name).await.unwrap();
    tokio::io::AsyncWriteExt::write_all(&mut wrong, b"C")
        .await
        .unwrap();
    agent::write_frame(
        &mut wrong,
        &json!({"id":0,"op":"hello","version":agent::VERSION,"token":"nope"}),
    )
    .await;
    let mut buf = [0u8; 1];
    let n = tokio::time::timeout(Duration::from_secs(2), wrong.read(&mut buf))
        .await
        .expect("agent must close the stream")
        .unwrap_or(0);
    assert_eq!(n, 0, "no reply to a wrong token");

    let r = control.request(json!({"op":"nope"})).await;
    assert_eq!(r["ok"], false);
    assert!(r["error"].as_str().unwrap().contains("unknown op"), "{r}");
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
async fn listing_the_apps_does_not_hold_back_the_request_after_it() {
    let (_raw, mut c, _g) = start().await;
    agent::write_frame(
        &mut c.stream,
        &json!({"id": 901, "op": "apps", "all": true}),
    )
    .await;
    agent::write_frame(&mut c.stream, &json!({"id": 902, "op": "state"})).await;
    let first = loop {
        let reply = agent::read_frame(&mut c.stream).await.unwrap();
        if reply["id"].as_u64().is_some_and(|id| id > 900) {
            break reply;
        }
    };
    assert_eq!(
        first["id"], 902,
        "the listing was answered before the state asked after it"
    );
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn accessibility_tree_of_the_taps_tab_has_24_buttons() {
    let (raw, mut c, _g) = start().await;
    testbed::open_tab(&raw.adb, &raw.serial, "taps").await;
    find_node(&mut c, ":id/b23").await;
    let tree = c.ok(json!({"op":"tree"})).await;
    let windows = tree["windows"].as_array().unwrap();
    assert!(windows.iter().any(|w| w["type"] == "application"));
    let (dw, dh) = (
        c.hello["display"]["w"].as_i64().unwrap(),
        c.hello["display"]["h"].as_i64().unwrap(),
    );
    for w in windows {
        let b = px(&w["bounds"]);
        let thin_edge_bar = w["type"] == "system"
            && b[2] - b[0] == dw
            && (b[3] - b[1]) * 10 <= dh
            && (b[1] == 0 || b[3] == dh);
        assert!(!thin_edge_bar, "status or navigation bar window kept: {w}");
    }
    let nodes = tree["nodes"].as_array().unwrap();
    for i in 0..24 {
        let suffix = format!(":id/b{i}");
        let n = nodes
            .iter()
            .find(|n| n["id"].as_str().is_some_and(|id| id.ends_with(&suffix)))
            .unwrap_or_else(|| panic!("b{i} missing"));
        assert_eq!(n["id"], format!("dev.phonedriver.testbed:id/b{i}"));
        assert_eq!(n["cls"], "android.widget.Button");
        assert_eq!(n["text"], format!("b{i}"));
        for key in ["p", "w", "b", "f", "a", "n"] {
            assert!(n.get(key).is_some(), "b{i} lacks {key}: {n}");
        }
        assert_eq!(px(&n["b"]).len(), 4);
        let f = n["f"].as_str().unwrap();
        assert!(f.contains('V') && f.contains('e'), "flags {f}");
        assert!(n["a"].as_array().unwrap().contains(&json!("tap")));
        assert!(n["p"].as_i64().unwrap() >= 0);
    }
    let buttons = nodes
        .iter()
        .filter(|n| {
            n["id"].as_str().is_some_and(|id| {
                id.rsplit('/')
                    .next()
                    .is_some_and(|s| s.starts_with('b') && s[1..].parse::<u32>().is_ok())
            })
        })
        .count();
    assert_eq!(buttons, 24);
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn tap_gesture_lands_within_one_pixel_and_two_pointers_both_log() {
    let (raw, mut c, _g) = start().await;
    let density = c.hello["density"].as_f64().unwrap();
    testbed::open_tab(&raw.adb, &raw.serial, "taps").await;
    let b17 = find_node(&mut c, ":id/b17").await;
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
async fn video_header_keeps_the_display_shape_and_a_frame_follows() {
    let (raw, c, _g) = start().await;
    let (w, h) = (
        c.hello["display"]["w"].as_u64().unwrap() as u32,
        c.hello["display"]["h"].as_u64().unwrap() as u32,
    );
    let mut v = raw.video().await;
    let mut header = [0u8; 12];
    tokio::time::timeout(Duration::from_secs(3), v.read_exact(&mut header))
        .await
        .expect("codec header")
        .unwrap();
    assert_eq!(&header[..4], b"h264");
    let (vw, vh) = (
        u32::from_be_bytes(header[4..8].try_into().unwrap()),
        u32::from_be_bytes(header[8..12].try_into().unwrap()),
    );
    assert!(
        vw <= w && vh <= h,
        "video {vw}x{vh} is larger than the display {w}x{h}"
    );
    let (aspect, video_aspect) = (w as f32 / h as f32, vw as f32 / vh as f32);
    assert!(
        (aspect - video_aspect).abs() < 0.02,
        "video {vw}x{vh} does not keep the display's shape {w}x{h}"
    );
    let mut seen_frame = false;
    let started = std::time::Instant::now();
    while started.elapsed() < Duration::from_secs(1) && !seen_frame {
        let mut fh = [0u8; 13];
        tokio::time::timeout(Duration::from_secs(1), v.read_exact(&mut fh))
            .await
            .expect("frame header")
            .unwrap();
        let len = u32::from_be_bytes(fh[9..13].try_into().unwrap()) as usize;
        let mut body = vec![0u8; len];
        v.read_exact(&mut body).await.unwrap();
        seen_frame = fh[8] & 1 == 0 && len > 0;
    }
    assert!(
        seen_frame,
        "no picture frame within 1 s of the stream start"
    );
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

/// Asks for the caret until `wanted` accepts it beside the plain field's bounds of the same moment: the field moves
/// while the keyboard opens.
async fn caret_when(
    c: &mut RawControl,
    what: &str,
    wanted: impl Fn(&Value, &[i64]) -> bool,
) -> Value {
    let mut last = String::new();
    for _ in 0..40 {
        let caret = c.ok(json!({"op":"caret"})).await;
        let field = px(&find_node(c, ":id/plain").await["b"]);
        if wanted(&caret, &field) {
            return caret;
        }
        last = format!("{caret} beside the field {field:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("no caret {what}: {last}");
}

fn in_field(caret: &Value, field: &[i64], right_of: f64) -> bool {
    let at = |key: &str| caret[key].as_f64().unwrap_or(f64::NAN);
    at("x") > right_of
        && at("x") < field[2] as f64
        && at("top") >= field[1] as f64
        && at("bottom") <= field[3] as f64
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn the_caret_of_the_focused_field_is_placed_where_its_text_ends() {
    let (raw, mut c, _g) = start().await;
    testbed::open_tab(&raw.adb, &raw.serial, "text").await;
    // A tap on an app that is still starting reaches no field.
    for _ in 0..5 {
        let (x, y) = center(&find_node(&mut c, ":id/plain").await);
        tap(&mut c, x, y).await;
        tokio::time::sleep(Duration::from_millis(700)).await;
        let plain = find_node(&mut c, ":id/plain").await;
        if plain["f"].as_str().is_some_and(|f| f.contains('F')) {
            break;
        }
    }
    caret_when(&mut c, "of the empty field", |v, field| {
        v["empty"].is_array() && px(&v["empty"]) == field
    })
    .await;

    c.ok(json!({"op":"text","mode":"keys","text":"iiii"})).await;
    let short = caret_when(&mut c, "after iiii", |v, field| {
        in_field(v, field, field[0] as f64)
    })
    .await;
    let end = short["x"].as_f64().unwrap();
    c.ok(json!({"op":"text","mode":"keys","text":"mm"})).await;
    let long = caret_when(&mut c, "after mm", |v, field| in_field(v, field, end)).await;
    eprintln!("after iiii {short} after mm {long}");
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
async fn apps_lists_the_testbed_and_launch_foregrounds_it() {
    let (_raw, mut c, _g) = start().await;
    let apps = c.ok(json!({"op":"apps"})).await;
    let testbed_app = apps["apps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["package"] == testbed::PACKAGE)
        .unwrap_or_else(|| panic!("testbed not listed: {apps}"));
    assert_eq!(testbed_app["label"], "phonedriver testbed");
    assert_eq!(testbed_app["system"], false);

    c.ok(json!({"op":"key","keycode":3})).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    c.ok(json!({"op":"launch","package":testbed::PACKAGE}))
        .await;
    let mut foreground = Value::Null;
    for _ in 0..40 {
        foreground = c.ok(json!({"op":"state"})).await["foreground"].clone();
        if foreground == testbed::PACKAGE {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(foreground, testbed::PACKAGE);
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

/// A reset of the adb connection ends the agent. One that ended between the kick's two calls left the shade over the
/// next launch, whose app then drew nothing for 19 s (emulator, API 37, a replay with `adb reconnect` forced in it).
#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE with su"]
async fn a_shade_kick_cut_off_with_its_agent_is_closed_by_the_next_one() {
    let (raw, mut c, _g) = start().await;
    let (adb, serial) = (raw.adb.clone(), raw.serial.clone());
    let sh = |cmd: &str| {
        let (adb, serial, cmd) = (adb.clone(), serial.clone(), cmd.to_string());
        async move { adb.shell(&serial, &cmd).await.unwrap().stdout_text() }
    };
    testbed::open_tab(&adb, &serial, "hollow").await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    sh("cmd statusbar collapse").await;
    c.ok(json!({"op":"wake"})).await;
    sh("logcat -b events -c").await;
    let cutter = tokio::spawn(sh(
        "su 0 sh -c 'logcat -b events -s notification_panel_revealed -m 1 > /dev/null; pkill -9 -f dev[.]phonedriver[.]agent'",
    ));
    tokio::time::sleep(Duration::from_millis(500)).await;
    agent::write_frame(&mut c.stream, &json!({"id":99,"op":"tree"})).await;
    tokio::time::timeout(Duration::from_secs(10), cutter)
        .await
        .expect("the hollow tab did not trigger the kick")
        .unwrap();
    drop((c, raw));
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let left = sh("dumpsys window | grep mCurrentFocus").await;

    let next = agent::launch(&adb, &serial).await;
    let _control = next.control().await;
    let mut after = sh("dumpsys window | grep mCurrentFocus").await;
    for _ in 0..16 {
        if !is_shade(&after) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        after = sh("dumpsys window | grep mCurrentFocus").await;
    }
    sh("cmd statusbar collapse").await;
    assert!(
        is_shade(&left),
        "the cut kick left no shade to close: {left}"
    );
    assert!(
        !is_shade(&after),
        "the next agent left the shade open: {after}"
    );
}

/// A reset of the adb connection ends the agent. One that ended with a finger down left Android holding that finger,
/// and it refused the touches that came after as an inconsistent event (emulator, API 37).
#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn a_finger_left_down_by_an_ended_agent_is_lifted_by_the_next_one() {
    fingers_left_down_are_lifted("true").await;
}

/// An agent from before the note left none of its files behind.
#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn a_finger_left_down_by_an_agent_that_kept_no_note_is_lifted_by_the_next_one() {
    fingers_left_down_are_lifted("rm -f /data/local/tmp/phonedriver-fingers*").await;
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

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn paste_waits_for_a_field_that_takes_focus_late() {
    let (raw, mut c, _g) = start().await;
    testbed::open_tab(&raw.adb, &raw.serial, "text").await;
    find_node(&mut c, ":id/plain").await;
    testbed::clear_log(&raw.adb, &raw.serial).await;
    testbed::open_tab(&raw.adb, &raw.serial, "latefocus").await;
    find_node(&mut c, ":id/late").await;
    c.ok(json!({"op":"text","mode":"paste","text":"late text"}))
        .await;
    let log = testbed::wait_for_log(&raw.adb, &raw.serial, 2000, |l| {
        l.iter()
            .any(|e| e["ev"] == "text" && e["value"] == "late text")
    })
    .await;
    assert!(
        log.iter()
            .any(|e| e["ev"] == "text" && e["field"] == "late" && e["value"] == "late text"),
        "{log:?}"
    );
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn set_into_a_field_that_refuses_set_text_selects_all_and_pastes_over_it() {
    let (raw, mut c, _g) = start().await;
    testbed::open_tab(&raw.adb, &raw.serial, "stubborn").await;
    let field = find_node(&mut c, ":id/stubborn").await;
    let (x, y) = center(&field);
    tap(&mut c, x, y).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    testbed::clear_log(&raw.adb, &raw.serial).await;
    c.ok(json!({"op":"text","mode":"set","text":""})).await;
    c.ok(json!({"op":"text","mode":"set","text":"3710658"}))
        .await;
    let log = testbed::wait_for_log(&raw.adb, &raw.serial, 2000, |l| {
        l.iter()
            .any(|e| e["ev"] == "text" && e["field"] == "stubborn" && e["value"] == "3710658")
    })
    .await;
    assert!(
        log.iter()
            .any(|e| e["field"] == "stubborn" && e["value"] == "3710658"),
        "{log:?}"
    );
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
