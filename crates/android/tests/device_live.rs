use crate::support;

use std::time::Duration;

use phonedriver_android::device::AndroidDevice;
use phonedriver_core::device::{
    AppId, Button, ClipboardOp, DeviceApps, DeviceCore, DeviceEvent, DeviceInput, DeviceScreen,
    Gesture, ImageFormat, Key, Quality, TextInput, TimedPoint, Url,
};
use phonedriver_core::element::Role;
use phonedriver_core::geometry::Point;
use phonedriver_core::prune::{Node, prune};
use support::agent as raw;
use support::testbed;

const UNICODE: &str = "héllo 世界 مرحبا 👋🏽";

async fn connect() -> (AndroidDevice, String, tokio::sync::MutexGuard<'static, ()>) {
    let guard = raw::exclusive().await;
    let (adb, serial) = (support::adb(), support::serial());
    testbed::ensure_installed(&adb, &serial).await;
    let device = AndroidDevice::connect(
        &adb,
        &serial,
        phonedriver_core::device::DisplayMode::Main,
        None,
    )
    .await
    .unwrap();
    (device, serial, guard)
}

async fn nodes(device: &AndroidDevice) -> Vec<Node> {
    prune(&device.tree().await.unwrap())
}

const COLD_START: Duration = Duration::from_secs(10);

async fn wait_for_node(
    device: &AndroidDevice,
    within: Duration,
    pred: impl Fn(&Node) -> bool,
) -> Option<Node> {
    let start = std::time::Instant::now();
    loop {
        if let Some(n) = nodes(device).await.into_iter().find(&pred) {
            return Some(n);
        }
        if start.elapsed() > within {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn tap_at(p: Point) -> Gesture {
    Gesture {
        fingers: vec![vec![
            TimedPoint { at: p, t_ms: 0 },
            TimedPoint { at: p, t_ms: 50 },
        ]],
    }
}

fn label_starts(n: &Node, text: &str) -> bool {
    n.label
        .as_deref()
        .is_some_and(|l| l.to_lowercase().starts_with(&text.to_lowercase()))
}

async fn open_settings(serial: &str) {
    let adb = support::adb();
    adb.shell(serial, "am force-stop com.android.settings")
        .await
        .unwrap();
    adb.shell(serial, "am start -a android.settings.SETTINGS")
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn settings_tree_has_the_network_and_internet_button_and_a_tap_opens_it() {
    let (device, serial, _g) = connect().await;
    open_settings(&serial).await;
    let info = device.info().clone();
    assert!(info.id.starts_with("android:"));
    assert!(
        info.screen.w > 200.0 && info.screen.w < 1000.0,
        "points: {info:?}"
    );

    // Settings on API 37 adds its Google row above this one after the list first draws, so tap where two reads agree.
    let is_network = |n: &Node| n.role == Role::Button && label_starts(n, "Network & internet");
    let mut button = wait_for_node(&device, Duration::from_secs(5), is_network)
        .await
        .expect("a Button labeled Network & internet");
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let again = wait_for_node(&device, Duration::from_secs(1), is_network)
            .await
            .expect("a Button labeled Network & internet");
        if again.bounds == button.bounds {
            break;
        }
        button = again;
    }
    device
        .gesture(tap_at(button.bounds.center()))
        .await
        .unwrap();

    // The screen opened 2 to 3 s after the tap on a cold-started Settings (API 37 emulator, software GPU).
    let airplane = wait_for_node(&device, Duration::from_secs(6), |n| {
        label_starts(n, "Airplane mode")
    })
    .await;
    assert!(
        airplane.is_some(),
        "the Network & internet screen did not open after a tap at {:?}: {:?}",
        button.bounds.center(),
        nodes(&device)
            .await
            .iter()
            .map(|n| (n.label.clone(), n.bounds.y))
            .collect::<Vec<_>>()
    );
    let screen = nodes(&device).await;
    assert!(
        !screen
            .iter()
            .any(|n| n.role == Role::Button && label_starts(n, "Connected devices")),
        "the main Settings list should be gone"
    );
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn screenshot_is_a_png_of_the_display_in_points_and_frames_move_after_input() {
    let (device, serial, _g) = connect().await;
    testbed::open_tab(&support::adb(), &serial, "taps").await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    let image = device.screenshot(Quality(90)).await.unwrap();
    assert_eq!(image.format, ImageFormat::Png);
    let info = device.info();
    assert!(
        (image.width as f32 - info.screen.w).abs() <= 1.0,
        "{image:?} {info:?}"
    );
    assert!(
        (image.height as f32 - info.screen.h).abs() <= 1.0,
        "{image:?} {info:?}"
    );
    assert_eq!(&image.bytes[..8], b"\x89PNG\r\n\x1a\n");

    let mut frames = device.frames().expect("android has a frame stream");
    let before = frames.borrow_and_update().seq;
    let toggle = wait_for_node(&device, Duration::from_secs(3), |n| n.role == Role::Switch)
        .await
        .expect("the Dark theme switch");
    device
        .gesture(tap_at(toggle.bounds.center()))
        .await
        .unwrap();
    let moved = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            frames.changed().await.unwrap();
            let f = *frames.borrow();
            if f.seq > before && f.changed_area_pt2 > 0.0 {
                return f;
            }
        }
    })
    .await
    .expect("a changed frame after the tap");
    assert!(moved.changed_box.is_some());
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn text_clipboard_keys_buttons_apps_and_events() {
    let (device, serial, _g) = connect().await;
    let adb = support::adb();
    let mut events = device.events();
    testbed::open_tab(&adb, &serial, "text").await;
    // The install before the test stops the testbed; its cold start took 2.5 to 2.9 s on the API 37 emulator.
    let field = wait_for_node(&device, COLD_START, |n| {
        n.id.as_deref().is_some_and(|i| i.ends_with(":id/plain"))
    })
    .await
    .expect("the plain field");
    device.gesture(tap_at(field.bounds.center())).await.unwrap();
    tokio::time::sleep(Duration::from_millis(800)).await;

    device
        .clipboard(ClipboardOp::Set("OLD-CLIP".into()))
        .await
        .unwrap();
    testbed::clear_log(&adb, &serial).await;
    device.text(TextInput::Paste(UNICODE.into())).await.unwrap();
    let log = testbed::wait_for_log(&adb, &serial, 2000, |l| {
        l.iter().any(|e| e["ev"] == "text" && e["value"] == UNICODE)
    })
    .await;
    assert!(
        log.iter()
            .any(|e| e["field"] == "plain" && e["value"] == UNICODE),
        "{log:?}"
    );
    assert_eq!(
        device.clipboard(ClipboardOp::Get).await.unwrap().as_deref(),
        Some("OLD-CLIP")
    );
    let windows = adb
        .shell(&serial, "dumpsys window windows")
        .await
        .unwrap()
        .stdout_text();
    let overlay = windows
        .split("Window #")
        .find(|w| w.contains("ClipboardOverlay}"))
        .unwrap_or_default();
    assert!(
        !overlay.contains("isVisible=true"),
        "the clipboard preview covers the bottom left of the screen and takes the next tap there: {overlay}"
    );

    testbed::clear_log(&adb, &serial).await;
    device.key(Key::Backspace).await.unwrap();
    let log = testbed::wait_for_log(&adb, &serial, 2000, |l| !l.is_empty()).await;
    assert!(log.iter().any(|e| e["ev"] == "text"), "{log:?}");

    let apps = device.apps().await.unwrap();
    assert!(
        apps.iter()
            .any(|a| a.id.0 == testbed::PACKAGE && a.name == "phonedriver testbed")
    );

    device.button(Button::Home).await.unwrap();
    let mut left = false;
    for _ in 0..30 {
        if device
            .foreground()
            .await
            .unwrap()
            .is_some_and(|a| a.0 != testbed::PACKAGE)
        {
            left = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(left, "Home did not leave the testbed");
    device
        .launch(&AppId(testbed::PACKAGE.into()), false)
        .await
        .unwrap();
    let mut back = false;
    for _ in 0..30 {
        if device.foreground().await.unwrap() == Some(AppId(testbed::PACKAGE.into())) {
            back = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(back, "launch did not foreground the testbed");

    let mut saw_window = false;
    while let Ok(e) = events.try_recv() {
        saw_window |= matches!(e, DeviceEvent::WindowChanged { .. });
    }
    assert!(saw_window, "no WindowChanged event during Home and launch");

    let handled = device
        .open_url(&Url("https://example.com".into()), None)
        .await;
    assert!(handled.is_ok(), "{handled:?}");
    device.button(Button::Home).await.unwrap();
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn screenshots_keep_working_while_the_screen_is_idle_and_no_frames_arrive() {
    let (device, serial, _g) = connect().await;
    testbed::open_tab(&support::adb(), &serial, "taps").await;
    let mut frames = device.frames().expect("android has a frame stream");
    let start = std::time::Instant::now();
    let mut idle_for = Duration::ZERO;
    let mut last = frames.borrow_and_update().seq;
    let mut last_at = std::time::Instant::now();
    while start.elapsed() < Duration::from_secs(25) && idle_for < Duration::from_millis(1500) {
        if tokio::time::timeout(Duration::from_millis(100), frames.changed())
            .await
            .is_ok()
            && frames.borrow().seq != last
        {
            last = frames.borrow().seq;
            last_at = std::time::Instant::now();
        }
        idle_for = last_at.elapsed();
    }
    assert!(
        idle_for >= Duration::from_millis(1500),
        "this emulator kept sending frames for 25 s, so the idle case was not reached"
    );
    let image = device.screenshot(Quality(90)).await;
    assert!(image.is_ok(), "{image:?}");
}

/// D580: on a connection made while the screen was off, every window list waited 5 s in Android and came back empty,
/// the retries outlasted the 30 s a reply may take, and the call ended as a disconnected device.
#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn a_connection_made_while_the_screen_is_off_answers_and_wakes_it() {
    let _g = raw::exclusive().await;
    let (adb, serial) = (support::adb(), support::serial());
    adb.shell(&serial, "input keyevent KEYCODE_SLEEP")
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(6)).await;
    let device = AndroidDevice::connect(
        &adb,
        &serial,
        phonedriver_core::device::DisplayMode::Main,
        None,
    )
    .await;
    let answered = async {
        let device = device.as_ref().map_err(|e| e.to_string())?;
        let started = std::time::Instant::now();
        let state = device.screen_state().await.map_err(|e| e.to_string())?;
        device.tree().await.map_err(|e| e.to_string())?;
        let took = started.elapsed();
        let blind = device.screenshot(Quality(90)).await.map(|i| i.bytes.len());
        Ok::<_, String>((state.on, took, blind))
    }
    .await;
    adb.shell(
        &serial,
        "input keyevent KEYCODE_WAKEUP; wm dismiss-keyguard; input keyevent KEYCODE_HOME",
    )
    .await
    .unwrap();
    let (on, took, blind) = answered.expect("a dark phone answers");
    println!("dark: state and tree in {took:?}, screenshot {blind:?}");
    assert!(!on, "the screen was off");
    assert!(
        took < Duration::from_secs(15),
        "state and tree took {took:?}"
    );
    if let Err(e) = blind {
        assert!(e.to_string().contains("the screen is off"), "{e}");
    }
    let device = device.unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(device.screen_state().await.unwrap().on);
    let woken = std::time::Instant::now();
    while let Err(e) = device.screenshot(Quality(90)).await {
        assert!(
            woken.elapsed() < Duration::from_secs(30),
            "no picture once the screen is on: {e}"
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn connect_returns_once_the_first_frame_has_arrived() {
    let (device, _serial, _g) = connect().await;
    let frames = device.frames().expect("android has a frame stream");
    assert!(
        frames.borrow().seq > 0,
        "no frame yet right after connect: {:?}",
        *frames.borrow()
    );
}

/// D515: a daemon that opens the phone's screen again while a handle to the old connection is still alive (the video
/// stream ended during an action, and a call still held the old device) was refused as `lane the phone's own screen
/// of this device is already open from this daemon`.
#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn a_second_connection_while_the_first_is_still_held_takes_the_phones_screen() {
    let (mut held, serial, _g) = connect().await;
    let rounds: u32 = std::env::var("PHONEDRIVER_LANE_ROUNDS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(50);
    let adb = support::adb();
    let (mut refused, mut blind) = (0, 0);
    for round in 0..rounds {
        match AndroidDevice::connect(
            &adb,
            &serial,
            phonedriver_core::device::DisplayMode::Main,
            None,
        )
        .await
        {
            Ok(next) => {
                assert!(!nodes(&next).await.is_empty(), "round {round}");
                if let Err(e) = next.screenshot(Quality(100)).await {
                    blind += 1;
                    eprintln!("round {round}: {e}");
                }
                held = next;
            }
            Err(e) => {
                refused += 1;
                eprintln!("round {round}: {e}");
            }
        }
    }
    drop(held);
    eprintln!(
        "reconnected in {} of {rounds} rounds, {blind} of them with no picture",
        rounds - refused
    );
    assert_eq!(refused, 0, "{refused} of {rounds} connections were refused");
    assert_eq!(blind, 0, "{blind} of {rounds} new connections got no video");
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE on Android 13 or later"]
async fn the_testbed_on_the_hidden_display_gets_the_taps_and_is_a_task_of_that_display() {
    let _g = raw::exclusive().await;
    let (adb, serial) = (support::adb(), support::serial());
    testbed::ensure_installed(&adb, &serial).await;
    let device = AndroidDevice::connect(
        &adb,
        &serial,
        phonedriver_core::device::DisplayMode::Hidden,
        None,
    )
    .await
    .unwrap();
    let id = device.hidden_display().expect("a hidden display id");
    assert!(id > 0);
    testbed::clear_log(&adb, &serial).await;
    device
        .launch(&AppId(testbed::PACKAGE.into()), false)
        .await
        .unwrap();
    let button = wait_for_node(&device, Duration::from_secs(10), |n| {
        n.label.as_deref() == Some("b1")
    })
    .await
    .expect("button b1 on the hidden display's tree");
    device
        .gesture(tap_at(button.bounds.center()))
        .await
        .unwrap();
    let log = testbed::wait_for_log(&adb, &serial, 3000, |l| {
        l.iter().any(|e| e["ev"] == "tap" && e["id"] == "b1")
    })
    .await;
    assert!(
        log.iter().any(|e| e["ev"] == "tap" && e["id"] == "b1"),
        "{log:?}"
    );
    let dump = adb
        .shell(&serial, "dumpsys activity activities")
        .await
        .unwrap()
        .stdout_text();
    let on_display = dump
        .split("RootTask id=")
        .filter(|t| t.contains(&format!("displayId={id}")))
        .any(|t| t.contains(testbed::PACKAGE));
    assert!(on_display, "the testbed is not on display {id}");
    let foreground = device.foreground().await.unwrap();
    assert_eq!(foreground, Some(AppId(testbed::PACKAGE.into())));
    drop(device);
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE on Android 13 or later"]
async fn two_lanes_of_one_phone_take_their_own_taps_at_the_same_time() {
    let _g = raw::exclusive().await;
    let (adb, serial) = (support::adb(), support::serial());
    testbed::ensure_installed(&adb, &serial).await;
    let hidden = phonedriver_core::device::DisplayMode::Hidden;
    let a = AndroidDevice::connect(&adb, &serial, hidden, Some("a"))
        .await
        .unwrap();
    let b = AndroidDevice::connect(&adb, &serial, hidden, Some("b"))
        .await
        .unwrap();
    assert_eq!(a.info().id, format!("android:{serial}+a"));
    assert_ne!(a.hidden_display(), b.hidden_display());

    testbed::clear_log(&adb, &serial).await;
    let settings = AppId("com.android.settings".into());
    let app = AppId(testbed::PACKAGE.into());
    let (on_a, on_b) = tokio::join!(a.launch(&app, false), b.launch(&settings, false));
    on_a.unwrap();
    on_b.unwrap();
    let button = wait_for_node(&a, Duration::from_secs(20), |n| {
        n.label.as_deref() == Some("b1")
    })
    .await
    .expect("button b1 on lane a");
    let row = wait_for_node(&b, Duration::from_secs(20), |n| {
        n.label.as_deref() == Some("Network & internet")
    })
    .await
    .expect("Settings on lane b");

    let (tap_a, tap_b) = tokio::join!(
        a.gesture(tap_at(button.bounds.center())),
        b.gesture(tap_at(row.bounds.center()))
    );
    tap_a.unwrap();
    tap_b.unwrap();
    let log = testbed::wait_for_log(&adb, &serial, 3000, |l| {
        l.iter().any(|e| e["ev"] == "tap" && e["id"] == "b1")
    })
    .await;
    assert!(
        log.iter().any(|e| e["ev"] == "tap" && e["id"] == "b1"),
        "lane a's tap did not reach the testbed: {log:?}"
    );
    wait_for_node(&b, Duration::from_secs(10), |n| {
        n.label.as_deref() == Some("Internet")
    })
    .await
    .expect("lane b's tap opened Network & internet");
    assert_eq!(a.foreground().await.unwrap(), Some(app));
    assert_eq!(b.foreground().await.unwrap(), Some(settings));

    let again = AndroidDevice::connect(&adb, &serial, hidden, Some("a"))
        .await
        .expect("the daemon's own newer connection takes lane a (D515)");
    assert_eq!(again.info().id, format!("android:{serial}+a"));
    again
        .launch(&AppId(testbed::PACKAGE.into()), false)
        .await
        .unwrap();
    again
        .screenshot(Quality(100))
        .await
        .expect("the newer connection to lane a has a picture while the older one is held");
    assert!(
        a.tree().await.is_err(),
        "the older connection to lane a stayed open"
    );
    drop(a);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(
        wait_for_node(&b, Duration::from_secs(5), |n| {
            n.label.as_deref() == Some("Internet")
        })
        .await
        .is_some(),
        "lane b stopped working when lane a was taken over and closed"
    );
    drop(again);
}
