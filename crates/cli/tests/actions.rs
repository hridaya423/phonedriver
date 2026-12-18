//! Tasks 3.2 to 3.6: what the verbs return and what they do on the device, checked against the testbed's log.

#![allow(dead_code)]

use crate::rig;

use rig::*;

async fn open_settings(rig: &Rig) {
    rig.adb
        .shell(&rig.serial, "am force-stop com.android.settings")
        .await
        .unwrap();
    rig.adb
        .shell(&rig.serial, "am start -a android.settings.SETTINGS")
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    rig.ok(&["snapshot", "--no-settle"]);
}

fn text(r: &serde_json::Value) -> &str {
    r["observation"]["text"].as_str().unwrap()
}

/// A browser nobody has opened yet asks to sign in or to accept its terms before it shows a page.
fn past_first_run(rig: &Rig, screen: &str) {
    for first_run in [
        "Stay signed out",
        "ACCEPT & CONTINUE",
        "NO THANKS",
        "No thanks",
    ] {
        if screen.contains(first_run) {
            rig.ok(&["tap", first_run]);
        }
    }
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn toggling_a_switch_returns_one_changed_line() {
    let rig = Rig::new().await;
    rig.tab("taps").await;
    let r = rig.json(&["tap", "Dark theme"]);
    assert_eq!(r["observation"]["kind"], "diff", "{r}");
    let lines: Vec<&str> = text(&r).lines().collect();
    let element = |l: &str| l.split(' ').nth(1).map(str::to_string);
    assert!(
        lines
            .iter()
            .all(|l| l.starts_with("~ @e") && element(l) == element(lines[0])),
        "every line is about the one switch: {lines:?}"
    );
    assert!(
        lines.len() == 1 || rig.serial == "emulator-5556",
        "one changed field, except on API 26 where the switch also flips the word ON or OFF in its label: {lines:?}"
    );
    assert!(
        lines.iter().any(|l| l.contains("off") && l.contains("on")),
        "{lines:?}"
    );
    let log = testbed::read_log(&rig.adb, &rig.serial).await;
    assert!(
        log.iter().any(|e| e["ev"] == "toggle" && e["on"] == true),
        "{log:?}"
    );
    rig.ok(&["tap", "Dark theme"]);
}

fn failure(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn list_rows_render_as_cells_with_their_position_and_the_list_says_its_size() {
    let rig = Rig::new().await;
    rig.tab("taps").await;
    fresh_list(&rig).await;
    let r = rig.json(&["snapshot", "--no-settle"]);
    assert!(
        r["text"].as_str().unwrap().contains("list 1000 rows"),
        "{r}"
    );
    let els = r["elements"].as_array().unwrap();
    let row = els.iter().find(|e| e["label"] == "Row 3").expect("Row 3");
    assert_eq!(row["role"], "cell");
    assert_eq!(row["position"]["row"], 3);
}

async fn fresh_list(rig: &Rig) {
    rig.adb
        .shell(&rig.serial, "am force-stop dev.phonedriver.testbed")
        .await
        .unwrap();
    rig.tab("list").await;
}

async fn open_list(rig: &Rig) -> Vec<serde_json::Value> {
    fresh_list(rig).await;
    elements(rig)
}

fn rows(els: &[serde_json::Value]) -> Vec<(u32, f64)> {
    els.iter()
        .filter_map(|e| {
            let n = e["label"].as_str()?.strip_prefix("Row ")?.parse().ok()?;
            Some((n, e["bounds"]["y"].as_f64()?))
        })
        .collect()
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn scroll_down_moves_the_list_about_60_percent_of_the_viewport_without_a_fling() {
    let rig = Rig::new().await;
    let els = open_list(&rig).await;
    let list = els
        .iter()
        .filter(|e| e["actions"].as_str().unwrap().contains("SCROLL_DOWN"))
        .max_by(|a, b| {
            a["bounds"]["h"]
                .as_f64()
                .partial_cmp(&b["bounds"]["h"].as_f64())
                .unwrap()
        })
        .unwrap_or_else(|| panic!("no scrollable list in {els:#?}"));
    let viewport = list["bounds"]["h"].as_f64().unwrap();
    let before = rows(&els);
    let r = rig.json(&["scroll", "down"]);
    assert_eq!(r["changed"], true, "{r}");
    let after = rows(&elements(&rig));
    let (n0, y0) = before[1];
    let y1 = after
        .iter()
        .find(|(n, _)| *n == n0)
        .map(|(_, y)| *y)
        .unwrap_or_else(|| {
            let (first, fy) = after[0];
            let h = before[2].1 - before[1].1;
            fy - f64::from(first - n0) * h
        });
    let moved = y0 - y1;
    assert!(
        (0.45 * viewport..=0.75 * viewport).contains(&moved),
        "moved {moved} of {viewport}"
    );
    let log = events(&rig, "scroll", 1).await;
    assert!(!log.is_empty());
    let all = testbed::read_log(&rig.adb, &rig.serial).await;
    assert!(
        all.iter()
            .filter(|e| e["ev"] == "scroll_state")
            .all(|e| e["state"] != 2),
        "the list flung: {all:?}"
    );
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn a_ref_to_a_row_that_scrolled_away_is_stale_or_still_that_row() {
    let rig = Rig::new().await;
    let els = open_list(&rig).await;
    let row3 = els.iter().find(|e| e["label"] == "Row 3").unwrap();
    let r3 = row3["ref"].as_str().unwrap().to_string();
    rig.ok(&["scroll", "down"]);
    testbed::clear_log(&rig.adb, &rig.serial).await;
    let out = rig.cli(&["tap", &format!("@{r3}")]);
    let log = testbed::read_log(&rig.adb, &rig.serial).await;
    let taps: Vec<_> = log.iter().filter(|e| e["ev"] == "row").collect();
    if out.status.success() {
        assert!(taps.iter().all(|e| e["n"] == 3), "{taps:?}");
    } else {
        assert!(taps.is_empty(), "{taps:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("stale") || err.contains("no longer"), "{err}");
    }
}

async fn stop_testbed(rig: &Rig) {
    rig.adb
        .shell(&rig.serial, "am force-stop dev.phonedriver.testbed")
        .await
        .unwrap();
}

async fn surface(rig: &Rig) -> (String, f64, f64) {
    stop_testbed(rig).await;
    rig.tab("gestures").await;
    let els = elements(rig);
    let e = find(&els, "text", "Gesture surface");
    let (x, y) = center(e);
    (e["ref"].as_str().unwrap().to_string(), x, y)
}

async fn touches(rig: &Rig, last: &str) -> Vec<serde_json::Value> {
    let log = testbed::wait_for_log(&rig.adb, &rig.serial, 4000, |l| {
        l.iter().any(|e| e["ev"] == "touch" && e["action"] == last)
    })
    .await;
    log.into_iter().filter(|e| e["ev"] == "touch").collect()
}

fn at(e: &serde_json::Value, action: &str) -> Vec<f64> {
    e.as_array()
        .unwrap()
        .iter()
        .filter(|t| t["action"] == action)
        .map(|t| t["t"].as_f64().unwrap())
        .collect()
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn swipe_left_is_one_finger_moving_left_and_fast_lifts_while_moving() {
    let rig = Rig::new().await;
    surface(&rig).await;
    rig.ok(&["swipe", "left"]);
    let log = touches(&rig, "ACTION_UP").await;
    assert!(
        log.iter().all(|e| e["ptrs"].as_array().unwrap().len() == 1),
        "one pointer only"
    );
    let xs: Vec<f64> = log
        .iter()
        .map(|e| e["ptrs"][0]["x_dp"].as_f64().unwrap())
        .collect();
    assert!(xs.len() >= 6, "{xs:?}");
    assert!(xs.windows(2).all(|w| w[1] <= w[0] + 0.5), "{xs:?}");
    assert!(xs[0] - xs[xs.len() - 1] > 100.0, "{xs:?}");

    testbed::clear_log(&rig.adb, &rig.serial).await;
    rig.ok(&["swipe", "left", "--fast"]);
    let log = touches(&rig, "ACTION_UP").await;
    let moves: Vec<&serde_json::Value> = log
        .iter()
        .filter(|e| e["action"] == "ACTION_MOVE")
        .collect();
    let n = moves.len();
    assert!(n >= 2, "{log:?}");
    let dx = moves[n - 2]["ptrs"][0]["x_dp"].as_f64().unwrap()
        - moves[n - 1]["ptrs"][0]["x_dp"].as_f64().unwrap();
    let dt = moves[n - 1]["t"].as_f64().unwrap() - moves[n - 2]["t"].as_f64().unwrap();
    let up = log.iter().find(|e| e["action"] == "ACTION_UP").unwrap();
    let gap = up["t"].as_f64().unwrap() - moves[n - 1]["t"].as_f64().unwrap();
    assert!(dx / dt * 1000.0 > 1000.0, "{dx} dp in {dt} ms");
    assert!(gap < 40.0, "lifted {gap} ms after the last move");
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn a_long_press_of_800_ms_logs_down_and_up_800_ms_apart() {
    let rig = Rig::new().await;
    let (r, _, _) = surface(&rig).await;
    rig.ok(&["tap", &format!("@{r}"), "--long", "800"]);
    let log = touches(&rig, "ACTION_UP").await;
    let d = at(&serde_json::Value::Array(log.clone()), "ACTION_DOWN")[0];
    let u = at(&serde_json::Value::Array(log.clone()), "ACTION_UP")[0];
    assert!((770.0..=830.0).contains(&(u - d)), "{} ms", u - d);
}

fn app_id(r: &serde_json::Value) -> String {
    r["observation"]["header"]["app"]["id"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn press_home_puts_the_launcher_in_the_foreground() {
    let rig = Rig::new().await;
    stop_testbed(&rig).await;
    rig.tab("taps").await;
    let r = rig.json(&["press", "home"]);
    assert!(app_id(&r).contains("launcher"), "{r}");
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn press_back_on_the_second_screen_returns_to_the_first() {
    let rig = Rig::new().await;
    rig.tab("settle").await;
    rig.ok(&["--expect-change", "1500", "tap", "Open second"]);
    let r = rig.json(&["press", "back"]);
    let t = text(&r);
    assert!(
        t.contains("Open second") || t == "the screen before the last one is back, unchanged",
        "{r}"
    );
    let log = testbed::wait_for_log(&rig.adb, &rig.serial, 3000, |l| {
        l.iter()
            .any(|e| e["ev"] == "second" && e["state"] == "destroyed")
    })
    .await;
    assert!(
        log.iter()
            .any(|e| e["ev"] == "second" && e["state"] == "destroyed"),
        "{log:?}"
    );
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn press_notifications_shows_the_shade_with_a_posted_notification() {
    let rig = Rig::new().await;
    rig.tab("taps").await;
    let _ = rig
        .adb
        .shell(
            &rig.serial,
            "pm grant dev.phonedriver.testbed android.permission.POST_NOTIFICATIONS",
        )
        .await;
    rig.adb
        .shell(
            &rig.serial,
            "am start -n dev.phonedriver.testbed/.MainActivity --es notify 'code 482913'",
        )
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
    let r = rig.json(&["--expect-change", "1500", "press", "notifications"]);
    let shown = text(&r).contains("482913") || {
        let s = rig.json(&["snapshot"]);
        s["text"].as_str().unwrap().contains("482913")
    };
    rig.adb
        .shell(&rig.serial, "cmd statusbar collapse")
        .await
        .unwrap();
    assert!(shown, "{r}");
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn launch_by_label_or_package_foregrounds_the_testbed_with_a_full_snapshot() {
    let rig = Rig::new().await;
    for app in ["phonedriver testbed", "dev.phonedriver.testbed"] {
        rig.ok(&["press", "home"]);
        let r = rig.json(&["launch", app]);
        assert_eq!(r["observation"]["kind"], "full", "{app}: {r}");
        assert_eq!(app_id(&r), "dev.phonedriver.testbed", "{app}: {r}");
    }
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn open_a_deep_link_shows_that_row_and_a_web_link_shows_the_page() {
    let rig = Rig::new().await;
    rig.tab("taps").await;
    let r = rig.json(&[
        "--expect-change",
        "1500",
        "open",
        "dev.phonedriver.testbed://list/640",
    ]);
    assert!(text(&r).contains("Row 640"), "{r}");
    let r = rig.json(&["--expect-change", "3000", "open", "https://example.com"]);
    let mut shown = text(&r).contains("Example Domain");
    for _ in 0..8 {
        if shown {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let s = rig.json(&["snapshot"]);
        let t = s["text"].as_str().unwrap();
        if t.contains("Open with") {
            rig.ok(&["tap", "Chrome"]);
            rig.ok(&["tap", "JUST ONCE"]);
        }
        past_first_run(&rig, t);
        shown = t.contains("Example Domain");
    }
    assert!(shown, "{r}");
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn clear_empties_a_plain_field_and_the_testbed_logs_an_empty_value() {
    let rig = Rig::new().await;
    rig.tab("text").await;
    rig.ok(&["type", "hello", "--into", "plain"]);
    testbed::wait_for_log(&rig.adb, &rig.serial, 3000, |l| {
        l.iter()
            .any(|e| e["field"] == "plain" && e["value"] == "hello")
    })
    .await;
    testbed::clear_log(&rig.adb, &rig.serial).await;
    let r = rig.json(&["clear", "plain"]);
    assert_eq!(r["verified"], true, "{r}");
    let log = testbed::wait_for_log(&rig.adb, &rig.serial, 3000, |l| {
        l.iter()
            .any(|e| e["ev"] == "text" && e["field"] == "plain" && e["value"] == "")
    })
    .await;
    assert!(
        log.iter()
            .any(|e| e["ev"] == "text" && e["field"] == "plain" && e["value"] == ""),
        "{log:?}"
    );
    let last = log
        .iter()
        .rfind(|e| e["ev"] == "text" && e["field"] == "plain")
        .unwrap();
    assert_eq!(last["value"], "", "{log:?}");
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn clipboard_set_then_get_prints_what_was_set_in_unicode_too() {
    let rig = Rig::new().await;
    rig.ok(&["clipboard", "set", "x"]);
    assert_eq!(rig.ok(&["clipboard"]).trim(), "x");
    rig.ok(&["clipboard", "set", UNICODE]);
    assert_eq!(rig.ok(&["clipboard", "get"]).trim(), UNICODE);
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn after_a_paste_type_the_device_clipboard_is_what_it_was_before() {
    let rig = Rig::new().await;
    rig.tab("text").await;
    rig.ok(&["clipboard", "set", "before-clip"]);
    let r = rig.json(&["type", "hello", "--into", "plain", "--mode", "paste"]);
    assert_eq!(r["verified"], true, "{r}");
    let log = testbed::read_log(&rig.adb, &rig.serial).await;
    assert!(
        log.iter()
            .any(|e| e["field"] == "plain" && e["value"] == "hello"),
        "{log:?}"
    );
    assert_eq!(rig.ok(&["clipboard"]).trim(), "before-clip");
    let r = rig.json(&["type", "again", "--into", "plain", "--mode", "paste"]);
    assert_eq!(r["verified"], true, "{r}");
    assert_eq!(rig.ok(&["clipboard"]).trim(), "before-clip");
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn a_shown_keyboard_marks_the_button_under_it_and_tapping_that_button_hides_the_keyboard_first()
 {
    let rig = Rig::new().await;
    rig.tab("text").await;
    let before = rig.ok(&["snapshot"]);
    assert!(!before.contains("keyboard shown"), "{before}");
    assert!(
        !before
            .lines()
            .any(|l| l.contains("\"Send\"") && l.contains("under-keyboard")),
        "{before}"
    );
    rig.ok(&["tap", "plain"]);
    let mut shown = String::new();
    for _ in 0..30 {
        shown = rig.ok(&["snapshot"]);
        if shown.contains("keyboard shown") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    assert!(shown.contains("keyboard shown"), "{shown}");
    let send = shown
        .lines()
        .find(|l| l.contains("\"Send\""))
        .unwrap_or_else(|| panic!("no Send button: {shown}"));
    assert!(send.ends_with("under-keyboard"), "{send}");

    testbed::clear_log(&rig.adb, &rig.serial).await;
    let r = rig.json(&["tap", "Send"]);
    assert!(
        r["summary"]
            .as_str()
            .unwrap()
            .starts_with("hid the keyboard, then"),
        "{r}"
    );
    let log = testbed::wait_for_log(&rig.adb, &rig.serial, 3000, |l| {
        l.iter().any(|e| e["id"] == "send")
    })
    .await;
    assert!(log.iter().any(|e| e["id"] == "send"), "{log:?}");
}

fn reads(r: &serde_json::Value) -> u32 {
    let summary = r["summary"].as_str().unwrap();
    let after = summary.split(" after ").nth(1).unwrap();
    after.split(' ').next().unwrap().parse().unwrap()
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn wait_for_a_row_returns_as_soon_as_the_deep_link_has_shown_it() {
    let rig = Rig::new().await;
    stop_testbed(&rig).await;
    rig.ok(&["--no-settle", "open", "dev.phonedriver.testbed://list/640"]);
    let started = std::time::Instant::now();
    let r = rig.json(&["--timeout", "8000", "wait", "Row 640"]);
    assert!(r["summary"].as_str().unwrap().contains("appeared"), "{r}");
    assert!(
        r["observation"]["text"]
            .as_str()
            .unwrap()
            .contains("\"Row 640\""),
        "{r}"
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "took {:?}",
        started.elapsed()
    );
    assert!(reads(&r) <= 10, "{r}");
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn opening_pages_one_after_another_reuses_one_browser_tab() {
    let rig = Rig::new().await;
    let tabs = |t: &str| {
        t.split("See ")
            .nth(1)
            .and_then(|r| r.split(' ').next())
            .map(str::to_string)
    };
    rig.ok(&["open", "https://example.com"]);
    let mut first = None;
    for _ in 0..8 {
        let screen = rig.ok(&["snapshot"]);
        first = tabs(&screen);
        if first.is_some() {
            break;
        }
        past_first_run(&rig, &screen);
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
    rig.ok(&["open", "https://example.org"]);
    rig.ok(&["open", "https://example.net"]);
    let after = tabs(&rig.ok(&["snapshot"]));
    assert!(first.is_some(), "no tab count on screen");
    assert_eq!(first, after);
}
