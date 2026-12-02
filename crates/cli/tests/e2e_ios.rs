//! End-to-end tests: the real CLI and daemon against the iOS testbed on a booted simulator, checked against the
//! testbed's event log. On the Mac that hosts the simulator:
//! `PHONEDRIVER_TEST_DEVICE=sim:<udid> cargo test -p phonedriver --test all e2e_ios:: -- --ignored --test-threads=1`.

#![cfg(unix)]
#![allow(dead_code)]

use phonedriver_ios::testbed;

use std::path::PathBuf;
use std::process::Output;
use std::sync::Once;
use std::time::{Duration, Instant};

use assert_cmd::Command;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

static INSTALL: Once = Once::new();

fn udid() -> String {
    let v =
        std::env::var("PHONEDRIVER_TEST_DEVICE").expect("set PHONEDRIVER_TEST_DEVICE=sim:<udid>");
    v.strip_prefix("sim:").unwrap_or(&v).to_string()
}

struct Rig {
    udid: String,
    home: PathBuf,
}

impl Rig {
    /// Another person's daemon on the same Simulator: its own home, so its own runner.
    fn second() -> Rig {
        let mut rig = Rig::new();
        rig.home.as_mut_os_string().push("-b");
        std::fs::create_dir_all(&rig.home).unwrap();
        rig
    }

    fn new() -> Rig {
        let udid = udid();
        INSTALL.call_once(|| testbed::install(&udid));
        let home = std::env::temp_dir().join(format!("phonedriver-e2e-ios-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        Rig { udid, home }
    }

    fn command(&self) -> Command {
        let mut c = Command::cargo_bin("phonedriver").unwrap();
        c.env("PHONEDRIVER_HOME", &self.home)
            .env_remove("PHONEDRIVER_SESSION")
            .env_remove("PHONEDRIVER_SECRET")
            .arg("--device")
            .arg(format!("sim:{}", self.udid));
        c
    }

    fn cli(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }

    /// A snapshot whose daemon, if this call starts one, reads through the runner and starts it with the device.
    fn read_through_runner(&self) {
        let out = self
            .command()
            .env("PHONEDRIVER_SIM_RUNNER", "1")
            .args(["snapshot", "--no-settle"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.cli(args);
        assert!(
            out.status.success(),
            "phonedriver {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut all = vec!["--json"];
        all.extend_from_slice(args);
        serde_json::from_str(&self.ok(&all)).unwrap()
    }

    fn tab(&self, name: &str) {
        testbed::launch(&self.udid, name);
    }

    fn elements(&self) -> Vec<Value> {
        self.json(&["snapshot"])["elements"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    async fn daemon_pid(&self) -> u32 {
        let stream = phonedriver::daemon::socket::connect(&self.home.join("run/daemon.sock"))
            .await
            .unwrap();
        let (read, mut write) = tokio::io::split(stream);
        let req = json!({"jsonrpc": "2.0", "id": 1, "method": "hello",
                         "params": {"version": env!("CARGO_PKG_VERSION")}});
        write
            .write_all(format!("{req}\n").as_bytes())
            .await
            .unwrap();
        let mut line = String::new();
        BufReader::new(read).read_line(&mut line).await.unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        v["result"]["pid"].as_u64().unwrap() as u32
    }

    fn runners(&self) -> usize {
        let out = std::process::Command::new("pgrep")
            .args(["-f", &format!("test-without-building.*id={}", self.udid)])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).lines().count()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = self.cli(&["release"]);
    }
}

fn find<'a>(elements: &'a [Value], role: &str, label: &str) -> &'a Value {
    elements
        .iter()
        .find(|e| e["role"] == role && e["label"] == label)
        .unwrap_or_else(|| panic!("no {role} {label:?} in {elements:#?}"))
}

fn ref_of(e: &Value) -> String {
    format!("@{}", e["ref"].as_str().unwrap())
}

fn center(e: &Value) -> (f64, f64) {
    let b = &e["bounds"];
    (
        b["x"].as_f64().unwrap() + b["w"].as_f64().unwrap() / 2.0,
        b["y"].as_f64().unwrap() + b["h"].as_f64().unwrap() / 2.0,
    )
}

#[test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE=sim:<udid>"]
fn devices_lists_the_simulator_tier() {
    let rig = Rig::new();
    let list = rig.json(&["devices"]);
    let me = list
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == format!("sim:{}", rig.udid))
        .expect("simulator not listed");
    assert_eq!(me["tier"], "simulator");
    assert!(me["os"].as_str().unwrap().starts_with("iOS "));
}

#[test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE=sim:<udid>"]
fn snapshot_then_tap_a_ref_lands_on_its_center_and_returns_a_diff() {
    let rig = Rig::new();
    rig.tab("taps");
    let first = |verb: &str| {
        rig.command()
            .env("PHONEDRIVER_SESSION", "first-snapshot")
            .arg(verb)
            .output()
            .unwrap()
    };
    rig.ok(&["release"]);
    let text = String::from_utf8(first("snapshot").stdout).unwrap();
    first("release");
    assert!(
        text.starts_with(&format!("device sim:{}", rig.udid)),
        "a session's first snapshot names the device: {text}"
    );
    assert!(text.contains("app dev.phonedriver.testbed"), "{text}");
    let els = rig.elements();
    let b17 = find(&els, "button", "B17");
    let (x, y) = center(b17);
    let r = rig.json(&["tap", &ref_of(b17)]);
    let log = testbed::wait_for(&rig.udid, "tap", |e| e["ev"] == "tap");
    let taps: Vec<&Value> = log.iter().filter(|e| e["ev"] == "tap").collect();
    assert_eq!(taps.len(), 1);
    assert_eq!(taps[0]["id"], "b17");
    for t in log.iter().filter(|e| e["ev"] == "touch") {
        assert!((t["x"].as_f64().unwrap() - x).abs() <= 0.5, "{t}");
        assert!((t["y"].as_f64().unwrap() - y).abs() <= 0.5, "{t}");
    }
    assert_eq!(r["observation"]["kind"], "diff", "{r}");
    assert_eq!(r["changed"], true, "{r}");
    assert_eq!(r["settled"], true, "{r}");
    let diff = r["observation"]["text"].as_str().unwrap();
    assert!(diff.starts_with('~'), "{diff}");
    assert!(diff.contains("\"Last tap: b17\""), "{diff}");
}

#[test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE=sim:<udid>"]
fn a_tab_switch_is_a_new_screen() {
    let rig = Rig::new();
    rig.tab("taps");
    rig.ok(&["snapshot"]);
    let r = rig.json(&["tap", "List"]);
    testbed::wait_for(&rig.udid, "tab list", |e| {
        e["ev"] == "tab" && e["name"] == "list"
    });
    assert_eq!(r["observation"]["kind"], "full", "{r}");
    assert!(
        r["observation"]["text"].as_str().unwrap().contains("Row 0"),
        "{r}"
    );
}

#[test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE=sim:<udid>"]
fn type_unicode_into_a_field_is_exact_and_verified() {
    let rig = Rig::new();
    rig.tab("text");
    let els = rig.elements();
    let field = els
        .iter()
        .find(|e| e["id"] == "text.plain")
        .expect("no plain field");
    let text = "héllo 世界 مرحبا 👋🏽";
    let r = rig.json(&["type", text, "--into", &ref_of(field)]);
    testbed::wait_for(&rig.udid, "plain", |e| {
        e["field"] == "plain" && e["value"] == text
    });
    assert_eq!(r["verified"], true, "{r}");
}

/// XCTest's delete key (`XCUIKeyboardKeyDelete`, sent as a key) hid the keyboard and erased nothing (iOS 26.5
/// Simulator), while the same character typed erases (decision D675).
#[test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE=sim:<udid>"]
fn press_backspace_erases_one_character() {
    let rig = Rig::new();
    rig.tab("text");
    let field = rig
        .elements()
        .iter()
        .find(|e| e["id"] == "text.plain")
        .map(ref_of)
        .expect("no plain field");
    rig.ok(&["type", "abc", "--into", &field]);
    rig.ok(&["press", "backspace"]);
    testbed::wait_for(&rig.udid, "plain \"ab\"", |e| {
        e["field"] == "plain" && e["value"] == "ab"
    });
}

#[test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE=sim:<udid>"]
fn a_secret_from_stdin_is_typed_and_never_written_down() {
    let rig = Rig::new();
    rig.tab("text");
    let els = rig.elements();
    let field = els
        .iter()
        .find(|e| e["id"] == "text.password")
        .expect("no password field");
    let secret = "hunter2-e2e-canary";
    let out = rig
        .command()
        .args(["--json", "type", "--secret", "--into", &ref_of(field)])
        .write_stdin(secret)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!String::from_utf8_lossy(&out.stdout).contains(secret));
    testbed::wait_for(&rig.udid, "password", |e| {
        e["field"] == "password" && e["length"] == secret.len()
    });
    for entry in walk(&rig.home) {
        let bytes = std::fs::read(&entry).unwrap_or_default();
        assert!(
            !String::from_utf8_lossy(&bytes).contains(secret),
            "{} holds the secret",
            entry.display()
        );
    }
}

/// XCTest's own open call writes the address into the runner's log and result bundle, where no mask reaches
/// (decision D694).
#[test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE=sim:<udid>"]
fn a_secret_in_an_opened_address_is_never_written_down() {
    let rig = Rig::new();
    rig.tab("text");
    let field = rig
        .elements()
        .iter()
        .find(|e| e["id"] == "text.plain")
        .map(ref_of)
        .expect("no plain field");
    let secret = "zq9-e2e-address-canary";
    let out = rig
        .command()
        .args(["type", "--secret", "--into", &field])
        .write_stdin(secret)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let url = format!("putb://tab/taps?token={secret}");
    assert!(!rig.ok(&["open", &url]).contains(secret));
    testbed::wait_for(&rig.udid, "the address", |e| {
        e["ev"] == "url" && e["url"] == url.as_str()
    });
    std::thread::sleep(Duration::from_secs(2));
    for entry in walk(&rig.home) {
        let bytes = std::fs::read(&entry).unwrap_or_default();
        assert!(
            !String::from_utf8_lossy(&bytes).contains(secret),
            "{} holds the secret",
            entry.display()
        );
    }
}

fn walk(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else if p.extension().is_none_or(|x| x != "png") {
            out.push(p);
        }
    }
    out
}

#[test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE=sim:<udid>"]
fn press_back_says_it_used_the_nav_bar_button() {
    let rig = Rig::new();
    rig.tab("nav");
    rig.ok(&["tap", "Open level 1"]);
    testbed::wait_for(&rig.udid, "level 1", |e| {
        e["ev"] == "nav" && e["level"] == 1
    });
    testbed::clear_log(&rig.udid);
    let r = rig.json(&["press", "back"]);
    assert_eq!(r["via"], "nav-button", "{r}");
    assert_eq!(r["summary"], "pressed back via nav-button", "{r}");
    testbed::wait_for(&rig.udid, "level 0", |e| {
        e["ev"] == "nav" && e["level"] == 0
    });
}

#[test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE=sim:<udid>"]
fn a_screenshot_is_one_pixel_per_point() {
    let rig = Rig::new();
    rig.tab("taps");
    let r = rig.json(&["screenshot"]);
    assert_eq!(
        (r["width"].as_u64(), r["height"].as_u64()),
        (Some(402), Some(874)),
        "{r}"
    );
    let png = std::fs::read(r["path"].as_str().unwrap()).unwrap();
    assert_eq!(&png[1..4], b"PNG");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE=sim:<udid>"]
async fn a_daemon_killed_alone_leaves_its_runner_to_the_next_and_its_process_group_ends_it() {
    let rig = Rig::new();
    let _ = std::process::Command::new("pkill")
        .args(["-f", &format!("test-without-building.*id={}", rig.udid)])
        .status();
    tokio::time::sleep(Duration::from_secs(2)).await;
    rig.read_through_runner();
    assert_eq!(rig.runners(), 1);
    let first = rig.daemon_pid().await;
    std::process::Command::new("kill")
        .args(["-KILL", &first.to_string()])
        .status()
        .unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(rig.runners(), 1, "the runner died with the daemon alone");

    let started = Instant::now();
    rig.read_through_runner();
    let took = started.elapsed();
    assert_eq!(rig.runners(), 1, "the second daemon started another runner");
    assert!(took < Duration::from_secs(3), "{took:?}");

    let second = rig.daemon_pid().await;
    assert_ne!(first, second);
    rig.ok(&["release"]);
    std::process::Command::new("kill")
        .args(["-TERM", &format!("-{first}")])
        .status()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while rig.runners() > 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(rig.runners(), 0, "the runner outlived its process group");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE=sim:<udid>"]
async fn rows_keep_their_role_and_ref_after_a_daemon_was_killed_while_its_runner_read() {
    let rig = Rig::new();
    rig.tab("list");
    rig.cli(&["daemon", "stop"]);
    rig.read_through_runner();
    let first = rig.daemon_pid().await;
    std::process::Command::new("kill")
        .args(["-KILL", &first.to_string()])
        .status()
        .unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        automation(&rig.udid),
        "1",
        "the daemon that died while its runner read left nothing to put right"
    );

    let before = rig.elements();
    let listed = rows_of_a_list(&before);
    assert_eq!(automation(&rig.udid), "0");
    // Row 1 is high enough that the runner is asked about a banner first (decision D156).
    rig.ok(&["tap", &ref_of(find_labelled(&before, "Row 1"))]);
    testbed::wait_for(&rig.udid, "row 1", |e| e["ev"] == "row" && e["n"] == 1);
    assert_eq!(rows_of_a_list(&rig.elements()), listed);
    rig.ok(&["daemon", "stop"]);
    end_runners(&rig.udid);
}

#[test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE=sim:<udid>"]
fn another_daemon_s_runner_does_not_change_how_this_one_lists_rows() {
    let (rig, other) = (Rig::new(), Rig::second());
    rig.tab("list");
    rig.cli(&["daemon", "stop"]);
    other.cli(&["daemon", "stop"]);
    let listed = rows_of_a_list(&rig.elements());
    other.read_through_runner();
    assert_eq!(automation(&rig.udid), "1", "XCTest attached");
    assert_eq!(rows_of_a_list(&rig.elements()), listed);
    rig.ok(&["daemon", "stop"]);
    other.ok(&["daemon", "stop"]);
    end_runners(&rig.udid);
}

/// XCTest's own tree lists Settings' General page twice while `AutomationEnabled` is false (decision D570).
#[test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE=sim:<udid>"]
fn another_daemon_s_reads_do_not_double_the_rows_this_one_s_runner_lists() {
    let (rig, other) = (Rig::new(), Rig::second());
    rig.tab("list");
    rig.cli(&["daemon", "stop"]);
    other.cli(&["daemon", "stop"]);
    rig.read_through_runner();
    other.ok(&["snapshot"]);
    let _ = std::process::Command::new("xcrun")
        .args(["simctl", "terminate", &rig.udid, "com.apple.Preferences"])
        .output();
    rig.ok(&["launch", "Settings"]);
    rig.ok(&["tap", "General"]);
    let general = rig.elements();
    let about = general.iter().filter(|e| e["label"] == "About").count();
    assert_eq!(about, 1, "{general:#?}");
    rig.ok(&["daemon", "stop"]);
    other.ok(&["daemon", "stop"]);
    end_runners(&rig.udid);
}

/// A runner started with the device is started again when it stops, from the same home and for the same Simulator
/// (decision D575).
#[test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE=sim:<udid>"]
fn a_runner_started_with_the_device_is_started_again_after_it_stops() {
    let rig = Rig::new();
    rig.tab("list");
    rig.cli(&["daemon", "stop"]);
    rig.read_through_runner();
    end_runners(&rig.udid);
    let _ = std::process::Command::new("xcrun")
        .args([
            "simctl",
            "terminate",
            &rig.udid,
            "dev.phonedriver.runner.xctrunner",
        ])
        .output();
    rows_of_a_list(&rig.elements());
    assert_eq!(rig.runners(), 1);
    rig.ok(&["daemon", "stop"]);
    end_runners(&rig.udid);
}

/// `PHONEDRIVER_SIM_HID=0` drives a Simulator's screen as an iPhone's: through the runner (decision D670).
#[test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE=sim:<udid>"]
fn with_hid_touches_off_a_tap_goes_through_the_runner() {
    let rig = Rig::new();
    rig.tab("taps");
    rig.cli(&["daemon", "stop"]);
    end_runners(&rig.udid);
    let out = rig
        .command()
        .env("PHONEDRIVER_SIM_HID", "0")
        .args(["--json", "snapshot", "--no-settle"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(rig.runners(), 0, "reading started a runner");
    let els = rig.elements();
    let b17 = find(&els, "button", "B17");
    assert!(
        center(b17).1 > 200.0,
        "a banner check would start the runner"
    );
    rig.ok(&["tap", &ref_of(b17)]);
    let log = testbed::wait_for(&rig.udid, "tap", |e| e["ev"] == "tap");
    assert!(log.iter().any(|e| e["ev"] == "tap" && e["id"] == "b17"));
    assert_eq!(rig.runners(), 1, "the tap did not go through the runner");
    rig.ok(&["daemon", "stop"]);
    end_runners(&rig.udid);
}

/// A daemon that drives this Simulator as an iPhone is driven: reads, buttons and touches through the runner.
fn as_an_iphone(rig: &Rig) {
    rig.cli(&["daemon", "stop"]);
    end_runners(&rig.udid);
    let out = rig
        .command()
        .env("PHONEDRIVER_SIM_RUNNER", "1")
        .env("PHONEDRIVER_SIM_HID", "0")
        .args(["snapshot", "--no-settle"])
        .output()
        .unwrap();
    assert!(out.status.success());
}

#[test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE=sim:<udid>"]
fn fifty_taps_through_the_runner_land_in_order() {
    let rig = Rig::new();
    rig.tab("taps");
    as_an_iphone(&rig);
    let els = rig.elements();
    let want: Vec<usize> = (0..50).map(|i| i * 7 % 10 + 1).collect();
    let refs: Vec<String> = (1..=10)
        .map(|n| ref_of(find(&els, "button", &format!("B{n}"))))
        .collect();
    for n in &want {
        rig.ok(&["tap", &refs[n - 1], "--no-settle"]);
    }
    let tapped = |log: &[Value]| -> Vec<String> {
        log.iter()
            .filter(|e| e["ev"] == "tap")
            .map(|e| e["id"].as_str().unwrap().to_string())
            .collect()
    };
    std::thread::sleep(Duration::from_secs(1));
    let log = testbed::read_log(&rig.udid);
    let want: Vec<String> = want.iter().map(|n| format!("b{n}")).collect();
    assert_eq!(tapped(&log), want);
    rig.ok(&["daemon", "stop"]);
    end_runners(&rig.udid);
}

/// Each round taps a field, types and erases a character without waiting for the screen, then swipes: the testbed's
/// log holds each in that order.
#[test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE=sim:<udid>"]
fn taps_keys_and_swipes_through_the_runner_land_in_order() {
    let rig = Rig::new();
    rig.tab("text");
    as_an_iphone(&rig);
    let field = rig
        .elements()
        .iter()
        .find(|e| e["id"] == "text.plain")
        .map(ref_of)
        .expect("no plain field");
    let mut typed = String::new();
    let mut want = Vec::new();
    for round in 0..8 {
        rig.ok(&["tap", &field, "--no-settle"]);
        rig.ok(&["type", &format!("{round}{round}7"), "--no-settle"]);
        rig.ok(&["press", "backspace", "--no-settle"]);
        // A swipe up starts on the keyboard, whose touches the testbed's window does not see. This one dismisses the
        // keyboard, so it settles: a tap during that animation leaves no field focused, with or without D672.
        rig.ok(&["swipe", "down"]);
        want.push("tap".to_string());
        want.push(format!("{typed}{round}{round}7"));
        typed.push_str(&format!("{round}{round}"));
        want.push(typed.clone());
        want.push("swipe".to_string());
    }
    std::thread::sleep(Duration::from_secs(1));
    let log = testbed::read_log(&rig.udid);
    let mut seen = Vec::new();
    let mut down: Option<f64> = None;
    for e in &log {
        match (e["ev"].as_str(), e["phase"].as_str()) {
            (Some("touch"), Some("began")) => down = e["y"].as_f64(),
            (Some("touch"), Some("ended" | "cancelled")) => {
                let moved = (e["y"].as_f64().unwrap() - down.unwrap()).abs() > 20.0;
                seen.push(if moved { "swipe" } else { "tap" }.to_string());
            }
            _ if e["ev"] == "text" && e["field"] == "plain" => {
                seen.push(e["value"].as_str().unwrap().to_string());
            }
            _ => {}
        }
    }
    let touches = |all: &[String]| -> Vec<String> {
        all.iter()
            .filter(|s| *s == "tap" || *s == "swipe")
            .cloned()
            .collect()
    };
    assert_eq!(touches(&seen), touches(&want), "{log:#?}");
    let mut left = seen.iter();
    for next in &want {
        assert!(
            left.any(|s| s == next),
            "{next:?} is not in the log after what came before it: {seen:?}"
        );
    }
    assert_eq!(
        log.iter()
            .rfind(|e| e["ev"] == "text" && e["field"] == "plain")
            .unwrap()["value"],
        typed
    );
    rig.ok(&["daemon", "stop"]);
    end_runners(&rig.udid);
}

/// The testbed's rows as `(ref, role, label)`, which are a list's.
fn rows_of_a_list(elements: &[Value]) -> Vec<(String, String, String)> {
    let rows: Vec<_> = elements
        .iter()
        .filter(|e| e["label"].as_str().is_some_and(|l| l.starts_with("Row ")))
        .map(|e| (ref_of(e), e["role"].to_string(), e["label"].to_string()))
        .collect();
    assert!(rows.len() > 5, "{elements:#?}");
    assert!(
        rows.iter().all(|(_, role, _)| role != "\"text\"")
            && elements.iter().any(|e| e["role"] == "list"),
        "the rows are not listed as a list's: {rows:?}"
    );
    rows
}

fn end_runners(udid: &str) {
    let _ = std::process::Command::new("pkill")
        .args(["-f", &format!("test-without-building.*id={udid}")])
        .status();
}

fn find_labelled<'a>(elements: &'a [Value], label: &str) -> &'a Value {
    elements
        .iter()
        .find(|e| e["label"] == label)
        .unwrap_or_else(|| panic!("nothing labelled {label:?} in {elements:#?}"))
}

fn automation(udid: &str) -> String {
    let out = std::process::Command::new("xcrun")
        .args(["simctl", "spawn", udid, "defaults", "read"])
        .args(["com.apple.Accessibility", "AutomationEnabled"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE=sim:<udid>"]
fn doctor_finds_xcode_the_simulator_and_a_runner_that_answers() {
    let rig = Rig::new();
    let out = rig
        .command()
        .env_remove("PHONEDRIVER_DEVICE")
        .arg("doctor")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(out.status.success(), "{text}");
    for name in ["xcode", "simulators", "runner build"] {
        assert!(
            text.lines()
                .any(|l| l.starts_with("ok") && l.contains(name)),
            "no ok line for {name}:\n{text}"
        );
    }
    let mine = text
        .lines()
        .find(|l| l.contains(&rig.udid) && l.contains("runner"))
        .unwrap_or_else(|| panic!("no runner line for {}:\n{text}", rig.udid));
    assert!(mine.starts_with("ok"), "{text}");
    let touch = text
        .lines()
        .find(|l| l.contains(&rig.udid) && l.contains("touch"))
        .unwrap_or_else(|| panic!("no touch line for {}:\n{text}", rig.udid));
    assert!(touch.starts_with("ok"), "{text}");
    assert!(!text.lines().any(|l| l.starts_with("fail")), "{text}");
}
