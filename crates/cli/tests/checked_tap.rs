//! A tap that asked for one control's own state (`until_checked`) is a claim about the phone, so these are the screens
//! on which the reply must not make it, and the one on which it must. The state is the app's own, read from the tree the
//! fake is asked for, so what a test scripts is everything the reply had to go on.
//!
//! The last test is the same tap with the early answer asked for (`PHONEDRIVER_EARLY_SETTLE=1`), which may reply off two
//! reads after the frame that drew the change, as long as they agree on that one control's state and nothing else
//! (decision D1342).

use crate::fakes;

use std::cell::Cell;
use std::sync::Arc;
use std::time::Duration;

use fakes::OneDevice;
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{Device, FrameRef};
use phonedriver_core::error::Error;
use phonedriver_core::geometry::{Rect, Scale};
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};

const SWITCH: &str = "android.widget.Switch";
const BUTTON: &str = "android.widget.Button";
const DIALOG: &str = "android.app.AlertDialog";

/// The device the early answer is asked of: an Android device, whose frames and ids the fake supplies.
const EMULATOR: &str = "android:emulator-5554";

/// The first row `screen` draws, and what an app presents when it toggles it: 21,600 pt², well over the settle's own
/// first-change area of 128.
const FIRST_ROW: Rect = Rect {
    x: 0.0,
    y: 100.0,
    w: 360.0,
    h: 60.0,
};

/// A screen of the app in front, one row per `(class, name, flags)`, `flags` being the whole `f` word: `vVec` is a
/// switch the app reports off, `vVecC` the same switch on, `vVc` one it shows but does not enable, and `vVe` a control
/// with no state of its own.
fn screen(rows: &[(&str, &str, &str)]) -> RawTree {
    let mut nodes = vec![json!({
        "p": -1, "w": 1, "cls": "android.widget.FrameLayout", "b": [0, 0, 360, 800], "f": "vVe",
    })];
    for (i, (class, name, flags)) in rows.iter().enumerate() {
        let top = 100 + 100 * i as i32;
        nodes.push(json!({
            "p": 0, "w": 1, "cls": class, "text": name,
            "b": [0, top, 360, top + 60], "f": flags, "a": ["tap"],
        }));
    }
    let whole = json!({
        "windows": [{"id": 1, "type": "application", "package": "com.example", "bounds": [0, 0, 360, 800]}],
        "nodes": nodes,
    });
    RawTree::from_android_json(&whole.to_string(), Scale { density: 1.0 }).unwrap()
}

/// A native screen whose only control is a switch named Sync, off or on as the app reports it.
fn sync(on: bool) -> RawTree {
    screen(&[(SWITCH, "Sync", if on { "vVecC" } else { "vVec" })])
}

/// A screen of one row per `(class, name, flags)` with the platform's own id for each node, counting from the first
/// row: the identity a tap is bound to before the touch.
fn numbered(rows: &[(&str, &str, &str)]) -> RawTree {
    let mut tree = screen(rows);
    for (i, node) in tree.nodes.iter_mut().skip(1).enumerate() {
        node.source_id = Some((37 + i).to_string());
    }
    tree
}

/// [`sync`] with the platform's own id for its node.
fn owned(on: bool) -> RawTree {
    numbered(&[(SWITCH, "Sync", if on { "vVecC" } else { "vVec" })])
}

/// A device that lists as the emulator, whichever device the fake says it is.
struct Emulator(OneDevice);

#[async_trait::async_trait]
impl DeviceSource for Emulator {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        let mut devices = self.0.list().await?;
        devices[0].id = EMULATOR.into();
        Ok(devices)
    }
    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
        self.0.connect(id).await
    }
}

/// The daemon in front of `fake`, listed as the emulator, with the home it keeps for as long as the caller holds it.
fn emulator(fake: Arc<FakeDevice>) -> (Arc<Daemon>, tempfile::TempDir) {
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(Emulator(OneDevice(fake))),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    (d, home)
}

fn setup(first: RawTree) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let fake = Arc::new(FakeDevice::new(vec![first]));
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(OneDevice(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    (d, fake, home)
}

thread_local! {
    static FRAMES: Cell<u64> = const { Cell::new(1) };
}

fn frame(over: Rect) -> FrameRef {
    let seq = FRAMES.with(|n| n.replace(n.get() + 1));
    FrameRef {
        seq,
        shown_by: None,
        device_us: None,
        changed_area_pt2: over.w * over.h,
        changed_box: Some(over),
    }
}

/// A frame over `place` every 50 ms, from `from` ms after the call until `until`: the app presenting the change its
/// tree then shows, while the rest of the screen is still going.
fn presenting(fake: &Arc<FakeDevice>, place: Rect, from: u64, until: u64) {
    let fake = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(from)).await;
        let mut at = from;
        while at < until {
            fake.push_frame(frame(place));
            tokio::time::sleep(Duration::from_millis(50)).await;
            at += 50;
        }
    });
}

/// One frame over the first row this long after the touch, drawn from the gesture's own hook: the settle takes its
/// frame cursor just before the touch, so a frame pushed from the test's own body can land before that cursor, where
/// the settle never sees it.
fn draw_after(fake: &Arc<FakeDevice>, after: u64) {
    let fake = Arc::downgrade(fake);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(after)).await;
        if let Some(fake) = fake.upgrade() {
            fake.push_frame(frame(FIRST_ROW));
        }
    });
}

/// The screen the agent is shown, so the tap below has one to be aimed on and to diff against.
async fn looked(d: &Daemon) {
    d.call("default", "snapshot", json!({}))
        .await
        .unwrap_or_else(|e| panic!("snapshot failed: {e:?}"));
}

/// The daemon's answer to a tap for `Sync`'s checked state, or its refusal.
async fn act(d: &Daemon, name: &str) -> Result<Value, RpcError> {
    d.call(
        "default",
        "act",
        json!({"action": {"kind": "tap", "target": {"text": name}}, "until_checked": true}),
    )
    .await
}

/// The touches the phone was sent: one tap is one, and a tap whose reply confirms nothing is not sent again.
fn touches(fake: &FakeDevice) -> usize {
    fake.calls()
        .iter()
        .filter(|c| matches!(c, Call::Gesture(_)))
        .count()
}

/// Whether the reply claims the state the tap was for was seen.
fn verified(r: &Value) -> bool {
    r["verified"] == json!(true)
}

/// A switch that already shows what the caller asked for: the tap would turn it off, and the caller could not tell that
/// reply from one that confirmed the state it wanted. It is refused with no touch at all.
#[tokio::test(start_paused = true)]
async fn a_switch_that_already_shows_the_state_is_refused_with_nothing_sent() {
    let (d, fake, _home) = setup(sync(true));
    looked(&d).await;
    let refused = act(&d, "Sync").await;
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(touches(&fake), 0, "{:?}", fake.calls());
}

/// The app turns the switch on as soon as it is tapped: the reply says so, off the state the app's own tree holds, while
/// other frames still draw over the screen. The two tests after it are this one with one thing changed, and each shows a
/// screen on which that claim would be a lie.
#[tokio::test(start_paused = true)]
async fn the_state_the_app_reports_after_the_touch_is_verified_while_the_screen_still_moves() {
    let (d, fake, _home) = setup(sync(false));
    looked(&d).await;
    fake.on_gesture(|_| Some(vec![sync(true)]));
    presenting(&fake, FIRST_ROW, 20, 20_000);
    let r = act(&d, "Sync")
        .await
        .unwrap_or_else(|e| panic!("act failed: {e:?}"));
    assert!(verified(&r), "{r}");
    assert_eq!(touches(&fake), 1, "{:?}", fake.calls());
}

/// A form that turns the switch on and undoes it before a second read can agree: the reads never agree, so the reply
/// claims no state, and the tap that showed nothing is not sent a second time.
#[tokio::test(start_paused = true)]
async fn a_state_that_goes_back_between_the_reads_is_not_verified_and_not_tapped_again() {
    let (d, fake, _home) = setup(sync(false));
    looked(&d).await;
    fake.on_gesture(|_| Some(vec![sync(true), sync(false)]));
    presenting(&fake, FIRST_ROW, 20, 20_000);
    let r = act(&d, "Sync")
        .await
        .unwrap_or_else(|e| panic!("act failed: {e:?}"));
    assert!(!verified(&r), "{r}");
    assert_eq!(touches(&fake), 1, "{:?}", fake.calls());
}

/// A prompt the app puts up with the change, as the Testbed's own permission switch does: every read after the touch
/// has a dialog that was not there before, so the state under it is no proof and the reply says nothing of it.
#[tokio::test(start_paused = true)]
async fn a_dialog_over_the_screen_keeps_the_state_unverified() {
    let (d, fake, _home) = setup(sync(false));
    looked(&d).await;
    fake.on_gesture(|_| {
        Some(vec![screen(&[
            (SWITCH, "Sync", "vVecC"),
            (DIALOG, "Allow Sync?", "vVe"),
        ])])
    });
    presenting(&fake, FIRST_ROW, 20, 20_000);
    let r = act(&d, "Sync")
        .await
        .unwrap_or_else(|e| panic!("act failed: {e:?}"));
    assert!(!verified(&r), "{r}");
    assert_eq!(touches(&fake), 1, "{:?}", fake.calls());
}

/// A control the state cannot be read from: no state of its own, a switch the app does not enable, or two switches of
/// one name that no tap can pick between. Each is refused before the touch, so nothing is sent and nothing is claimed.
#[tokio::test(start_paused = true)]
async fn a_control_the_state_cannot_be_read_from_is_refused_with_nothing_sent() {
    for (what, rows, name) in [
        ("a button", [(BUTTON, "Save", "vVe")].as_slice(), "Save"),
        (
            "a switch that reports no state",
            [(SWITCH, "Sync", "vVe")].as_slice(),
            "Sync",
        ),
        (
            "a switch the app does not enable",
            [(SWITCH, "Sync", "vVc")].as_slice(),
            "Sync",
        ),
        (
            "two switches of one name",
            [(SWITCH, "Sync", "vVec"), (SWITCH, "Sync", "vVec")].as_slice(),
            "Sync",
        ),
    ] {
        let (d, fake, _home) = setup(screen(rows));
        looked(&d).await;
        let refused = act(&d, name).await;
        assert!(refused.is_err(), "{what}: {refused:?}");
        assert_eq!(touches(&fake), 0, "{what}: {:?}", fake.calls());
    }
}

/// D1342: with `PHONEDRIVER_EARLY_SETTLE=1` a tap on a native switch may reply off two reads taken after the frame that
/// drew the change, while the rest of the screen still moves, and that reply says of itself that it is unsettled. Every
/// row but the first is that pair with one thing taken away or one thing changed, and each leaves the tap to the settle
/// it always had.
#[tokio::test(start_paused = true)]
async fn early_settle_needs_two_reads_of_the_same_changed_control_and_marks_the_reply_unsettled() {
    // The frame that draws the change this long after the touch, and how long a tree read takes to come back, as on a
    // device that answers its screen a moment late.
    const FRAME_AFTER: u64 = 40;
    const READ_TAKES: u64 = 20;
    let on = || vec![owned(true)];
    let split = || vec![owned(true), owned(false)];
    let mut replacement = owned(true);
    replacement.nodes[1].source_id = Some("38".into());
    let mut other = owned(true);
    other.windows[0].layer += 1;
    let replaced = || vec![replacement.clone()];
    let layered = || vec![other.clone()];
    for (what, screens, sequence, draws, eligible) in [
        ("one frame", on(), 1, true, true),
        ("a lost frame", on(), 2, true, false),
        ("disagreeing reads", split(), 1, true, false),
        ("no frame", on(), 1, false, false),
        ("the control replaced", replaced(), 1, true, false),
        ("another window layer", layered(), 1, true, false),
    ] {
        let fake = Arc::new(FakeDevice::new(vec![owned(false)]).with_id(EMULATOR));
        let (d, _home) = emulator(fake.clone());
        looked(&d).await;
        FRAMES.with(|n| n.set(sequence));
        let at_touch = Arc::downgrade(&fake);
        fake.on_gesture(move |_| {
            if let Some(device) = at_touch.upgrade()
                && draws
            {
                draw_after(&device, FRAME_AFTER);
            }
            Some(screens.clone())
        });
        fake.stall_trees(Duration::from_millis(READ_TAKES));
        let r = d
            .call(
                "default",
                "act",
                json!({"action":{"kind":"tap","target":{"text":"Sync"}}}),
            )
            .await
            .unwrap_or_else(|e| panic!("{what}: act failed: {e:?}"));
        let asked = std::env::var("PHONEDRIVER_EARLY_SETTLE").as_deref() == Ok("1");
        let early = eligible && asked;
        assert_eq!(r["settled"], !early, "{what}: {r}");
        let ms = r["settle_ms"].as_u64().unwrap();
        if early {
            let want = FRAME_AFTER + 2 * READ_TAKES;
            assert!(
                (want - 10..=want + 10).contains(&ms),
                "{what}: {ms} ms, wanted about {want}: {r}"
            );
        } else {
            // The ordinary settle answers this one, whether or not the early reply was asked for.
            assert!(ms >= 250, "{what}: {ms} ms: {r}");
        }
        assert_eq!(touches(&fake), 1, "{what}: {:?}", fake.calls());
    }
}
