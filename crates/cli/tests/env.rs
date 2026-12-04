use crate::fakes;

use std::sync::Arc;

use async_trait::async_trait;
use fakes::tree;
use phonedriver::daemon::envlock::{self, Record};
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::demo::DemoStep;
use phonedriver_core::device::{Capabilities, Device, DeviceCore};
use phonedriver_core::env::{EnvStep, Pin};
use phonedriver_core::error::Error;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};

struct One {
    fake: Arc<FakeDevice>,
    id: &'static str,
}

#[async_trait]
impl DeviceSource for One {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(vec![Listed {
            id: self.id.into(),
            model: "Fake".into(),
            os: None,
            tier: "fake".into(),
            capabilities: self.fake.info().capabilities,
        }])
    }
    async fn connect(&self, _id: &str) -> Result<Arc<dyn Device>, Error> {
        Ok(self.fake.clone())
    }
}

fn daemon_for(fake: &Arc<FakeDevice>, home: &tempfile::TempDir, id: &'static str) -> Arc<Daemon> {
    Daemon::new(
        Arc::new(One {
            fake: fake.clone(),
            id,
        }),
        Config {
            home: home.path().to_path_buf(),
        },
    )
}

fn setup() -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One"])]).lacking(Capabilities::FRAMES));
    fake.with_env(&[
        ("locale", Some("en-US")),
        ("tz", Some("America/New_York")),
        ("clock", None),
        ("font", Some("1.0")),
        ("theme", Some("light")),
        ("animations", None),
    ]);
    fake.with_demo(&[
        ("global/sysui_demo_allowed", Some("0")),
        ("global/sysui_tuner_demo_on", None),
    ]);
    let home = tempfile::tempdir().unwrap();
    (daemon_for(&fake, &home, "fake:1"), fake, home)
}

async fn env(d: &Daemon, params: Value) -> Value {
    d.call("default", "env", params)
        .await
        .unwrap_or_else(|e| panic!("env failed: {e:?}"))
}

async fn refused(d: &Daemon, params: Value) -> RpcError {
    d.call("default", "env", params)
        .await
        .expect_err("expected a refusal")
}

fn value(fake: &FakeDevice, key: &str) -> Option<String> {
    fake.env_values().unwrap()[key].clone()
}

fn record_path(home: &tempfile::TempDir) -> std::path::PathBuf {
    home.path().join("env-before/fake_1.json")
}

#[tokio::test(start_paused = true)]
async fn set_pins_each_value_and_says_what_it_was() {
    let (d, fake, home) = setup();
    let r = env(
        &d,
        json!({"action": "set", "values": {"locale": "de_de", "clock": "24", "font": "1.30"}}),
    )
    .await;
    assert_eq!(r["state"], "pinned", "{r}");
    let line = r["line"].as_str().unwrap();
    assert!(line.starts_with("ok pinned "), "{line}");
    assert!(line.contains("locale=de-DE (was en-US)"), "{line}");
    assert!(line.contains("clock=24 (was default)"), "{line}");
    assert!(line.contains("font=1.3 (was 1.0)"), "{line}");
    assert_eq!(value(&fake, "locale").as_deref(), Some("de-DE"));
    assert_eq!(value(&fake, "clock").as_deref(), Some("24"));
    assert_eq!(value(&fake, "theme").as_deref(), Some("light"), "untouched");
    assert!(record_path(&home).exists(), "the record is a file");
}

#[tokio::test(start_paused = true)]
async fn restore_puts_every_value_back_and_removes_the_record() {
    let (d, fake, home) = setup();
    env(
        &d,
        json!({"action": "set", "values": {"locale": "ja-JP", "clock": "24", "theme": "dark", "animations": "off"}}),
    )
    .await;
    let r = env(&d, json!({"action": "restore"})).await;
    assert_eq!(r["state"], "free", "{r}");
    assert!(
        r["line"].as_str().unwrap().starts_with("ok put back "),
        "{r}"
    );
    assert_eq!(value(&fake, "locale").as_deref(), Some("en-US"));
    assert_eq!(value(&fake, "clock"), None, "absent before, removed after");
    assert_eq!(value(&fake, "theme").as_deref(), Some("light"));
    assert_eq!(value(&fake, "animations"), None);
    assert!(!record_path(&home).exists());
    let again = env(&d, json!({"action": "restore"})).await;
    assert!(
        again["line"].as_str().unwrap().contains("nothing"),
        "{again}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_second_pin_of_a_key_keeps_the_first_value_it_replaced() {
    let (d, fake, _home) = setup();
    env(&d, json!({"action": "set", "values": {"theme": "dark"}})).await;
    env(&d, json!({"action": "set", "values": {"theme": "light"}})).await;
    env(&d, json!({"action": "restore"})).await;
    assert_eq!(value(&fake, "theme").as_deref(), Some("light"));
    env(&d, json!({"action": "set", "values": {"theme": "dark"}})).await;
    env(&d, json!({"action": "set", "values": {"theme": "dark"}})).await;
    env(&d, json!({"action": "restore"})).await;
    assert_eq!(value(&fake, "theme").as_deref(), Some("light"));
}

#[tokio::test(start_paused = true)]
async fn no_action_says_what_is_pinned_or_what_the_device_has() {
    let (d, _fake, _home) = setup();
    let r = env(&d, json!({})).await;
    assert_eq!(r["state"], "free", "{r}");
    assert!(r["line"].as_str().unwrap().contains("locale=en-US"), "{r}");
    env(&d, json!({"action": "set", "values": {"theme": "dark"}})).await;
    let r = env(&d, json!({})).await;
    assert_eq!(r["state"], "pinned", "{r}");
    assert!(
        r["line"]
            .as_str()
            .unwrap()
            .contains("theme=dark (was light)"),
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_wrong_value_is_refused_with_what_is_right_and_nothing_changes() {
    let (d, fake, home) = setup();
    for (values, said) in [
        (json!({"locale": "german"}), "a locale is"),
        (json!({"clock": "13"}), "12 or 24"),
        (json!({"volume": "5"}), "not a key env pins"),
        (json!({"time": "25:00"}), "a time is"),
        (json!({"battery": "101"}), "a battery is"),
        (json!({"wifi": "slow"}), "wifi is on or off"),
    ] {
        let e = refused(&d, json!({"action": "set", "values": values})).await;
        assert!(e.message.contains(said), "{e:?}");
    }
    let e = refused(&d, json!({"action": "set"})).await;
    assert!(e.message.contains("needs values"), "{e:?}");
    assert_eq!(value(&fake, "locale").as_deref(), Some("en-US"));
    assert!(!home.path().join("env-before").exists());
}

/// Decision D563: the device is asked whether it has each value before any is written.
#[tokio::test(start_paused = true)]
async fn a_value_the_device_does_not_have_is_refused_before_anything_is_written() {
    let (d, fake, home) = setup();
    fake.env_refuses("locale", "zz", "locale=zz: no language `zz`");
    let e = refused(
        &d,
        json!({"action": "set", "values": {"theme": "dark", "locale": "zz"}}),
    )
    .await;
    assert!(e.message.contains("no language `zz`"), "{e:?}");
    assert_eq!(value(&fake, "theme").as_deref(), Some("light"));
    assert!(!record_path(&home).exists());
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
}

#[tokio::test(start_paused = true)]
async fn a_phone_is_refused_whatever_the_value() {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One"])]).lacking(Capabilities::FRAMES));
    fake.with_env(&[("locale", Some("en-US"))]);
    let home = tempfile::tempdir().unwrap();
    let d = daemon_for(&fake, &home, "android:R58N123456");
    let e = refused(&d, json!({"action": "set", "values": {"locale": "de-DE"}})).await;
    assert!(e.message.contains("emulator or a Simulator only"), "{e:?}");
    assert_eq!(value(&fake, "locale").as_deref(), Some("en-US"));
}

#[tokio::test(start_paused = true)]
async fn a_device_that_keeps_the_old_value_pins_nothing_and_says_so() {
    let (d, fake, home) = setup();
    fake.env_ignores("theme");
    let e = refused(
        &d,
        json!({"action": "set", "values": {"locale": "de-DE", "theme": "dark"}}),
    )
    .await;
    assert!(
        e.message
            .contains("theme=dark: the device says light after the write"),
        "{e:?}"
    );
    assert_eq!(value(&fake, "locale").as_deref(), Some("en-US"), "put back");
    assert!(!record_path(&home).exists(), "nothing is pinned");
}

#[tokio::test(start_paused = true)]
async fn demo_on_is_pinned_with_the_rest_and_demo_off_goes_back_with_restore() {
    let (d, fake, _home) = setup();
    let r = env(
        &d,
        json!({"action": "set", "values": {"theme": "dark", "demo": "on"}}),
    )
    .await;
    assert!(r["line"].as_str().unwrap().contains("demo=on"), "{r}");
    assert_eq!(
        fake.demo_values().unwrap()["global/sysui_demo_allowed"].as_deref(),
        Some("1")
    );
    let r = env(&d, json!({"action": "restore"})).await;
    assert!(r["line"].as_str().unwrap().contains("demo=off"), "{r}");
    assert_eq!(
        fake.demo_values().unwrap()["global/sysui_demo_allowed"].as_deref(),
        Some("0")
    );
}

fn left(home: &tempfile::TempDir, scoped: bool) {
    envlock::write(
        home.path(),
        "fake:1",
        Some(&Record {
            device: "fake:1".into(),
            on_at_ms: 1,
            pins: vec![Pin {
                key: "locale".into(),
                was: Some("en-US".into()),
                set: "de-DE".into(),
            }],
            demo: false,
            scoped,
            daemon: std::process::id().wrapping_add(1),
        }),
    )
    .unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_pin_a_replay_left_behind_is_put_back_by_the_next_call_of_a_new_daemon() {
    let (_d, fake, home) = setup();
    fake.with_env(&[("locale", Some("de-DE")), ("theme", Some("light"))]);
    left(&home, true);
    let d = daemon_for(&fake, &home, "fake:1");
    d.call("default", "snapshot", json!({})).await.unwrap();
    assert_eq!(value(&fake, "locale").as_deref(), Some("en-US"));
    assert!(!record_path(&home).exists());
}

#[tokio::test(start_paused = true)]
async fn a_pin_a_person_made_stays_until_they_restore_it_and_env_says_so() {
    let (_d, fake, home) = setup();
    fake.with_env(&[("locale", Some("de-DE"))]);
    left(&home, false);
    let d = daemon_for(&fake, &home, "fake:1");
    d.call("default", "snapshot", json!({})).await.unwrap();
    assert_eq!(value(&fake, "locale").as_deref(), Some("de-DE"));
    let r = env(&d, json!({})).await;
    assert_eq!(r["state"], "pinned", "{r}");
    env(&d, json!({"action": "restore"})).await;
    assert_eq!(value(&fake, "locale").as_deref(), Some("en-US"));
}

#[tokio::test(start_paused = true)]
async fn a_replays_pin_is_refused_while_another_pin_is_held() {
    let (d, _fake, _home) = setup();
    env(&d, json!({"action": "set", "values": {"theme": "dark"}})).await;
    let e = refused(
        &d,
        json!({"action": "set", "scoped": true, "values": {"locale": "de-DE"}}),
    )
    .await;
    assert!(e.message.contains("pinned already"), "{e:?}");
    assert!(e.message.contains("--no-env"), "{e:?}");
}

#[tokio::test(start_paused = true)]
async fn a_marked_shot_is_a_step_the_journal_keeps_and_a_bad_name_is_refused() {
    let (d, _fake, _home) = setup();
    env(&d, json!({})).await;
    d.call("default", "mark", json!({"name": "home-1.png"}))
        .await
        .unwrap();
    let steps = d.call("default", "journal", json!({})).await.unwrap()["steps"].clone();
    assert_eq!(
        steps,
        json!([{"method": "shot", "params": {"name": "home-1.png"}}])
    );
    for bad in ["", "a b", "../x", &"n".repeat(41)] {
        let e = d
            .call("default", "mark", json!({"name": bad}))
            .await
            .expect_err("expected a refusal");
        assert!(e.message.contains("not a name for a shot"), "{e:?}");
    }
}

fn bar_setup(id: &'static str) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One"])]).lacking(Capabilities::FRAMES));
    fake.with_env(&[
        ("time", None),
        ("battery", None),
        ("wifi", Some("on")),
        ("clock", None),
        ("theme", Some("light")),
    ]);
    fake.with_demo(&[("global/sysui_demo_allowed", Some("0"))]);
    let home = tempfile::tempdir().unwrap();
    (daemon_for(&fake, &home, id), fake, home)
}

/// Each environment write and each demo step, in the order the device got them.
fn bar_calls(fake: &FakeDevice) -> Vec<String> {
    fake.calls()
        .iter()
        .filter_map(|c| match c {
            Call::Env(EnvStep::Put(values)) => Some(
                values
                    .iter()
                    .map(|(k, v)| format!("{k}={}", v.as_deref().unwrap_or("-")))
                    .collect::<Vec<_>>()
                    .join(" "),
            ),
            Call::Demo(DemoStep::On) => Some("demo on".into()),
            Call::Demo(DemoStep::Off { .. }) => Some("demo off".into()),
            _ => None,
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn time_battery_and_wifi_are_pinned_and_each_is_put_back() {
    let (d, fake, home) = bar_setup("fake:1");
    let r = env(
        &d,
        json!({"action": "set", "values": {"time": "9:41", "battery": "15", "wifi": "off", "clock": "24"}}),
    )
    .await;
    let line = r["line"].as_str().unwrap();
    for said in [
        "time=09:41 (was default)",
        "battery=15:unplugged (was default)",
        "wifi=off (was on)",
        "clock=24 (was default)",
    ] {
        assert!(line.contains(said), "{line}");
    }
    assert!(!line.contains("status bar only"), "{line}");
    assert_eq!(value(&fake, "time").as_deref(), Some("09:41"));
    assert_eq!(value(&fake, "battery").as_deref(), Some("15:unplugged"));
    assert_eq!(value(&fake, "wifi").as_deref(), Some("off"));
    let r = env(&d, json!({})).await;
    assert!(
        r["line"].as_str().unwrap().contains("battery=15:unplugged"),
        "{r}"
    );
    let r = env(&d, json!({"action": "restore"})).await;
    assert_eq!(r["state"], "free", "{r}");
    assert_eq!(value(&fake, "time"), None);
    assert_eq!(value(&fake, "battery"), None);
    assert_eq!(value(&fake, "wifi").as_deref(), Some("on"));
    assert_eq!(value(&fake, "clock"), None);
    assert!(!record_path(&home).exists());
}

#[tokio::test(start_paused = true)]
async fn a_simulator_is_told_that_wifi_and_battery_change_only_its_status_bar() {
    let (d, _fake, _home) = bar_setup("sim:ABCD");
    let r = env(&d, json!({"action": "set", "values": {"wifi": "off"}})).await;
    let line = r["line"].as_str().unwrap();
    assert!(
        line.contains("only the status bar") && line.contains("the Mac's network"),
        "{line}"
    );
    env(&d, json!({"action": "restore"})).await;
    let r = env(&d, json!({"action": "set", "values": {"theme": "dark"}})).await;
    assert!(!r["line"].as_str().unwrap().contains("status bar"), "{r}");
}

/// The demo dressing takes the status bar over, so a pin that lives there is taken off it first and put on again.
#[tokio::test(start_paused = true)]
async fn demo_on_over_a_pinned_status_bar_takes_the_pins_off_and_puts_them_on_again() {
    let (d, fake, home) = bar_setup("sim:ABCD");
    env(
        &d,
        json!({"action": "set", "values": {"time": "10:00", "battery": "20"}}),
    )
    .await;
    let r = env(&d, json!({"action": "set", "values": {"demo": "on"}})).await;
    assert!(r["line"].as_str().unwrap().contains("demo=on"), "{r}");
    assert_eq!(value(&fake, "time").as_deref(), Some("10:00"));
    assert_eq!(
        bar_calls(&fake),
        [
            "battery=20:unplugged time=10:00",
            "battery=- time=-",
            "demo on",
            "battery=20:unplugged time=10:00",
        ]
    );
    env(&d, json!({"action": "restore"})).await;
    assert_eq!(value(&fake, "time"), None);
    assert_eq!(value(&fake, "battery"), None);
    assert_eq!(
        bar_calls(&fake)[4..],
        ["battery=- time=-".to_string(), "demo off".to_string()]
    );
    assert!(!record_path(&home).exists());
}

/// The bar's values read under a demo dressing are the dressing's; once the dressing goes, they are not what a restore
/// puts back.
#[tokio::test(start_paused = true)]
async fn demo_off_under_a_pin_keeps_the_pin_and_forgets_the_dressing_as_what_was_there() {
    let (d, fake, _home) = bar_setup("sim:ABCD");
    env(&d, json!({"action": "set", "values": {"demo": "on"}})).await;
    fake.with_env(&[
        ("time", Some("09:41")),
        ("battery", None),
        ("wifi", Some("on")),
    ]);
    env(&d, json!({"action": "set", "values": {"time": "11:30"}})).await;
    fake.demo_off_clears(&["time"]);
    env(&d, json!({"action": "set", "values": {"demo": "off"}})).await;
    assert_eq!(value(&fake, "time").as_deref(), Some("11:30"), "kept");
    env(&d, json!({"action": "restore"})).await;
    assert_eq!(value(&fake, "time"), None, "not the dressing's 09:41");
}

#[tokio::test(start_paused = true)]
async fn the_demo_verb_over_a_pinned_status_bar_names_env_and_dresses_nothing() {
    let (d, fake, _home) = bar_setup("fake:1");
    env(&d, json!({"action": "set", "values": {"time": "10:00"}})).await;
    let e = d
        .call("default", "demo", json!({"action": "on"}))
        .await
        .expect_err("expected a refusal");
    assert!(
        e.message.contains("time=10:00") && e.message.contains("env set demo=on"),
        "{e:?}"
    );
    assert!(!bar_calls(&fake).iter().any(|c| c.starts_with("demo")));
    env(&d, json!({"action": "restore"})).await;
    d.call("default", "demo", json!({"action": "on"}))
        .await
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn the_demo_verb_is_refused_over_a_pin_the_simulator_lists_in_its_own_words() {
    let (d, fake, _home) = bar_setup("sim:ABCD");
    env(
        &d,
        json!({"action": "set", "values": {"time": "2026-12-01T09:41:00Z"}}),
    )
    .await;
    fake.with_env(&[("time", Some("09:41")), ("battery", None), ("wifi", None)]);
    let e = d
        .call("default", "demo", json!({"action": "on"}))
        .await
        .expect_err("expected a refusal");
    assert!(e.message.contains("time=2026-12-01T09:41:00.000Z"), "{e:?}");
    assert!(!bar_calls(&fake).iter().any(|c| c.starts_with("demo")));
}

#[tokio::test(start_paused = true)]
async fn demo_off_over_a_pinned_status_bar_is_refused_and_takes_nothing_off() {
    let (d, fake, _home) = bar_setup("fake:1");
    d.call("default", "demo", json!({"action": "on"}))
        .await
        .unwrap();
    env(&d, json!({"action": "set", "values": {"time": "10:00"}})).await;
    let before = bar_calls(&fake).len();
    let e = d
        .call("default", "demo", json!({"action": "off"}))
        .await
        .expect_err("expected a refusal");
    assert!(
        e.message.contains("time=10:00") && e.message.contains("env restore"),
        "{e:?}"
    );
    assert!(!bar_calls(&fake)[before..].iter().any(|c| c == "demo off"));
    assert_eq!(value(&fake, "time").as_deref(), Some("10:00"));
    env(&d, json!({"action": "restore"})).await;
    d.call("default", "demo", json!({"action": "off"}))
        .await
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_replay_s_pin_of_the_status_bar_left_by_a_dead_daemon_is_put_back() {
    let (_d, fake, home) = bar_setup("fake:1");
    fake.with_env(&[
        ("time", Some("09:41")),
        ("battery", Some("5:charging")),
        ("wifi", Some("off")),
    ]);
    let pin = |key: &str, was: Option<&str>, set: &str| Pin {
        key: key.into(),
        was: was.map(Into::into),
        set: set.into(),
    };
    envlock::write(
        home.path(),
        "fake:1",
        Some(&Record {
            device: "fake:1".into(),
            on_at_ms: 1,
            pins: vec![
                pin("time", None, "09:41"),
                pin("battery", None, "5:charging"),
                pin("wifi", Some("on"), "off"),
            ],
            demo: false,
            scoped: true,
            daemon: std::process::id().wrapping_add(1),
        }),
    )
    .unwrap();
    let d = daemon_for(&fake, &home, "fake:1");
    d.call("default", "snapshot", json!({})).await.unwrap();
    assert_eq!(value(&fake, "time"), None);
    assert_eq!(value(&fake, "battery"), None);
    assert_eq!(value(&fake, "wifi").as_deref(), Some("on"));
    assert!(!record_path(&home).exists());
}

/// `replay` pins the `.env` beside a run and puts it back when the run fails.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_replay_puts_time_battery_and_wifi_back() {
    let (d, fake, home) = bar_setup("fake:1");
    let socket = if cfg!(windows) {
        std::path::PathBuf::from(format!(
            r"\\.\pipe\phonedriver-test-{}-{}-env",
            std::process::id(),
            home.path().file_name().unwrap().to_string_lossy()
        ))
    } else {
        home.path().join("run").join("d.sock")
    };
    let listener = phonedriver::daemon::socket::listen(&socket).await.unwrap();
    tokio::spawn(d.serve_on(listener));
    let steps = home.path().join("run.steps");
    std::fs::write(
        &steps,
        r#"{"method":"wait","params":{"condition":{"appears":{"role":null,"text":"Never"}},"timeout_ms":200},"summary":"w"}
"#,
    )
    .unwrap();
    std::fs::write(
        home.path().join("run.env"),
        "time=2026-12-01T09:41:00Z\nbattery=100:charged\nwifi=off\n",
    )
    .unwrap();
    let mut replay = std::process::Command::new(assert_cmd::cargo::cargo_bin("phonedriver"));
    replay
        .env("PHONEDRIVER_HOME", home.path())
        .env("PHONEDRIVER_SOCKET", &socket)
        .env_remove("PHONEDRIVER_SESSION")
        .env_remove("PHONEDRIVER_DEVICE")
        .args(["replay", steps.to_str().unwrap()]);
    let out = tokio::task::spawn_blocking(move || replay.output().unwrap())
        .await
        .unwrap();
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!out.status.success(), "{said}");
    assert!(
        bar_calls(&fake)
            .contains(&"battery=100:charged time=2026-12-01T09:41:00.000Z wifi=off".to_string()),
        "{said}\n{:?}",
        bar_calls(&fake)
    );
    assert_eq!(value(&fake, "time"), None, "{said}");
    assert_eq!(value(&fake, "battery"), None, "{said}");
    assert_eq!(value(&fake, "wifi").as_deref(), Some("on"), "{said}");
    assert!(!record_path(&home).exists(), "{said}");
}
