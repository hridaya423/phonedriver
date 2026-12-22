use std::sync::Arc;
use std::time::Duration;

use crate::fakes::OneDevice;
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::{AppId, Device, DeviceEvent, FrameRef, Image, ImageFormat};
use phonedriver_core::geometry::{Rect, Scale};
use phonedriver_core::perf::Reading;
use phonedriver_core::raw::RawTree;
use phonedriver_core::storage::{File, Snapshot};
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};

fn screen(nodes: &[&str]) -> RawTree {
    screen_of("com.example", &nodes.join(","))
}

fn screen_of(package: &str, nodes: &str) -> RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"{package}","bounds":[0,0,360,800]}}],"bar":24,"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},{nodes}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn cart() -> RawTree {
    screen(&[
        r#"{"p":0,"w":1,"cls":"android.widget.TextView","text":"Cart","b":[0,20,360,60],"f":"vVe"}"#,
        r#"{"p":0,"w":1,"cls":"android.widget.TextView","text":"Total","b":[0,100,180,160],"f":"vVe"}"#,
        r#"{"p":0,"w":1,"cls":"android.widget.TextView","text":"€24.99","b":[180,100,360,160],"f":"vVe"}"#,
        r#"{"p":0,"w":1,"cls":"android.widget.Button","text":"Pay now","b":[0,300,360,360],"f":"vVe","a":["tap"]}"#,
    ])
}

fn png(width: u32, height: u32, paint: impl Fn(u32, u32) -> u8) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    let pixels: Vec<u8> = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .map(|(x, y)| paint(x, y))
        .collect();
    writer.write_image_data(&pixels).unwrap();
    drop(writer);
    out
}

pub(crate) fn picture(box_at: Option<(u32, u32)>) -> Vec<u8> {
    png(360, 800, |x, y| match box_at {
        Some((bx, by)) if (bx..bx + 80).contains(&x) && (by..by + 80).contains(&y) => 255,
        _ => 20,
    })
}

struct Rig {
    d: Arc<Daemon>,
    fake: Arc<FakeDevice>,
    home: tempfile::TempDir,
}

fn rig(tree: RawTree, shot: Option<Vec<u8>>) -> Rig {
    let mut fake = FakeDevice::new(vec![tree]).with_requests();
    if let Some(bytes) = shot {
        fake = fake.with_screenshot(Image {
            width: 360,
            height: 800,
            format: ImageFormat::Png,
            bytes,
        });
    }
    let fake = Arc::new(fake);
    let home = tempfile::tempdir().unwrap();
    let device: Arc<dyn Device> = fake.clone();
    let d = Daemon::new(
        Arc::new(OneDevice(device)),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    Rig { d, fake, home }
}

impl Rig {
    async fn serve(&self) -> std::path::PathBuf {
        let socket = if cfg!(windows) {
            std::path::PathBuf::from(format!(
                r"\\.\pipe\phonedriver-test-{}-{}-assert",
                std::process::id(),
                self.home.path().file_name().unwrap().to_string_lossy()
            ))
        } else {
            self.home.path().join("run").join("d.sock")
        };
        let listener = phonedriver::daemon::socket::listen(&socket).await.unwrap();
        tokio::spawn(self.d.clone().serve_on(listener));
        socket
    }

    async fn cli(&self, socket: &std::path::Path, args: &[&str]) -> (Option<i32>, String, String) {
        let mut c = assert_cmd::Command::cargo_bin("phonedriver").unwrap();
        c.env("PHONEDRIVER_HOME", self.home.path())
            .env("PHONEDRIVER_SOCKET", socket)
            .env_remove("PHONEDRIVER_SESSION")
            .env_remove("PHONEDRIVER_DEVICE")
            .env_remove("CI")
            .current_dir(self.home.path())
            .args(args);
        let out = tokio::task::spawn_blocking(move || c.output().unwrap())
            .await
            .unwrap();
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    async fn ok(&self, params: Value) -> Value {
        self.d
            .call("s", "assert", params)
            .await
            .unwrap_or_else(|e| panic!("assert failed: {e:?}"))
    }

    async fn fails(&self, params: Value) -> RpcError {
        self.d
            .call("s", "assert", params)
            .await
            .expect_err("expected the assertion to fail")
    }
}

#[tokio::test(start_paused = true)]
async fn a_text_that_is_on_the_screen_passes_and_one_that_is_not_fails_naming_what_is_shown() {
    let r = rig(cart(), None);
    let ok = r.ok(json!({"that": "text", "text": "Cart"})).await;
    assert_eq!(ok["summary"], "asserted \"Cart\" is on the screen", "{ok}");
    let e = r
        .fails(json!({"that": "text", "text": "Receipt", "timeout_ms": 0}))
        .await;
    assert_eq!(e.code, -32032, "{e:?}");
    assert_eq!(e.data["code_name"], "assert_failed");
    assert!(
        e.message
            .starts_with("assert failed: \"Receipt\" is not on the screen; it shows "),
        "{}",
        e.message
    );
    assert!(e.message.contains("\"Pay now\""), "{}", e.message);
    assert_eq!(e.data["kind"], "text");
    assert_eq!(e.data["expected"], "\"Receipt\" on the screen");
    assert!(e.data["actual"].as_str().unwrap().contains("\"Cart\""));
    assert_eq!(e.data["waited_ms"], 0);
}

#[tokio::test(start_paused = true)]
async fn an_assert_is_a_step_of_a_batch_and_stops_the_steps_after_it() {
    let r = rig(cart(), None);
    let ok =
        r.d.call(
            "s",
            "batch",
            json!({"steps": [
                {"kind": "assert", "that": "text", "text": "Cart"},
                {"kind": "assert", "that": "no-text", "text": "Error"},
            ]}),
        )
        .await
        .expect("both hold");
    assert_eq!(ok["ok"], true, "{ok}");
    let failed =
        r.d.call(
            "s",
            "batch",
            json!({"steps": [
                {"kind": "assert", "that": "text", "text": "Receipt", "timeout_ms": 0},
                {"kind": "assert", "that": "text", "text": "Cart"},
            ]}),
        )
        .await
        .expect("a failed batch answers");
    assert_eq!(failed["failed"]["step"], 1, "{failed}");
    assert_eq!(
        failed["failed"]["error"]["data"]["code_name"],
        "assert_failed"
    );
    let pixels =
        r.d.call(
            "s",
            "batch",
            json!({"steps": [{"kind": "assert", "that": "pixels", "baseline": "a.png"}]}),
        )
        .await
        .unwrap_err();
    assert!(
        pixels.message.contains("not a step of a batch"),
        "{}",
        pixels.message
    );
}

#[tokio::test(start_paused = true)]
async fn a_picture_within_the_tolerance_of_its_baseline_passes_and_a_changed_region_fails_naming_it()
 {
    let base = picture(None);
    let r = rig(cart(), Some(picture(None)));
    let params = |tolerance: f32| {
        json!({"that": "pixels", "baseline": "home.png", "tolerance": tolerance,
               "baseline_png": base64(&base)})
    };
    let ok = r.ok(params(1.0)).await;
    assert!(
        ok["summary"]
            .as_str()
            .unwrap()
            .starts_with("asserted the screen matches home.png (0.0% differs"),
        "{ok}"
    );

    let moved = rig(cart(), Some(picture(Some((100, 400)))));
    let e = moved.fails(params(1.0)).await;
    assert!(
        e.message
            .starts_with("assert failed: the screen differs from home.png in 1 region"),
        "{}",
        e.message
    );
    assert!(e.message.contains("96,400"), "{}", e.message);
    moved.ok(params(10.0)).await;

    let left_alone = json!({"that": "pixels", "baseline": "home.png", "region": [0, 0, 80, 80],
        "tolerance": 0.0, "baseline_png": base64(&base)});
    moved.ok(left_alone).await;
}

fn base64(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saved_run_holds_the_screen_to_its_assertions_and_a_failed_one_exits_6() {
    let r = rig(cart(), None);
    let socket = r.serve().await;
    let (code, out, err) = r.cli(&socket, &["assert", "text", "Cart"]).await;
    assert_eq!(code, Some(0), "{out}{err}");
    assert_eq!(out.trim(), "asserted \"Cart\" is on the screen");
    let (code, out, err) = r
        .cli(&socket, &["assert", "text", "Gone", "--timeout", "0"])
        .await;
    assert_eq!(code, Some(6), "{out}{err}");
    assert!(err.contains("\"Gone\" is not on the screen"), "{err}");
    let (code, ..) = r
        .cli(&socket, &["assert", "value", "Total", "€24.99"])
        .await;
    assert_eq!(code, Some(0));
    let file = r.home.path().join("cart.steps");
    let (code, _, err) = r.cli(&socket, &["save", file.to_str().unwrap()]).await;
    assert_eq!(code, Some(0), "{err}");
    let saved = std::fs::read_to_string(&file).unwrap();
    assert_eq!(saved.lines().count(), 2, "{saved}");
    assert!(saved.contains("\"method\":\"assert\""), "{saved}");

    let (code, out, err) = r.cli(&socket, &["replay", file.to_str().unwrap()]).await;
    assert_eq!(code, Some(0), "{out}{err}");
    assert!(out.contains("2 assertions held"), "{out}");
    assert!(
        out.contains("1. asserted \"Cart\" is on the screen"),
        "{out}"
    );

    let mixed = r.home.path().join("mixed.steps");
    std::fs::write(
        &mixed,
        [
            r#"{"method":"assert","params":{"that":"text","text":"Cart"}}"#,
            r#"{"method":"assert","params":{"that":"text","text":"Receipt","timeout_ms":0}}"#,
            r#"{"method":"assert","params":{"that":"no-text","text":"Cart"}}"#,
        ]
        .join("\n"),
    )
    .unwrap();
    let (code, out, err) = r.cli(&socket, &["replay", mixed.to_str().unwrap()]).await;
    assert_eq!(code, Some(6), "{out}{err}");
    assert!(err.contains("step 2 of 3 (assert text \"Receipt\") failed: assert failed: \"Receipt\" is not on the screen"), "{err}");
    assert!(
        !err.contains("step 3 of 3"),
        "it stopped at the first: {err}"
    );

    let (code, out, err) = r
        .cli(
            &socket,
            &["--json", "replay", mixed.to_str().unwrap(), "--keep-going"],
        )
        .await;
    assert_eq!(code, Some(6), "{out}{err}");
    let all: Value = serde_json::from_str(out.trim()).unwrap_or_else(|e| panic!("{e}: {out}"));
    let list = all["assertions"].as_array().unwrap();
    assert_eq!(list.len(), 3, "{all}");
    assert_eq!(list[0]["ok"], true);
    assert_eq!(
        (
            list[1]["ok"].clone(),
            list[1]["step"].clone(),
            list[1]["kind"].clone()
        ),
        (json!(false), json!(2), json!("text"))
    );
    assert_eq!(list[2]["kind"], "no-text");
    assert!(err.contains("2 of 3 assertions failed"), "{err}");

    let (code, out, _) = r
        .cli(
            &socket,
            &["--json", "--timeout", "0", "assert", "text", "Receipt"],
        )
        .await;
    assert_eq!(code, Some(6));
    let one: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(
        one["assertions"][0]["expected"],
        "\"Receipt\" on the screen"
    );
}

fn perf_reading(frames: u32, janky: u32, worst_ms: u32, memory_mb: u64) -> Reading {
    Reading {
        frames,
        janky,
        worst_ms,
        slow_ui: janky / 2,
        memory_kb: Some(memory_mb * 1024),
        stall_ms: None,
        emulator: true,
        frames_unread: None,
        ..Reading::default()
    }
}

fn measured(fake: FakeDevice) -> Rig {
    let fake = Arc::new(fake);
    fake.install(&[("com.example", "Example")]);
    fake.set_foreground(Some(AppId("com.example".into())));
    let home = tempfile::tempdir().unwrap();
    let device: Arc<dyn Device> = fake.clone();
    let d = Daemon::new(
        Arc::new(OneDevice(device)),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    Rig { d, fake, home }
}

#[tokio::test(start_paused = true)]
async fn assert_perf_holds_within_its_limits_and_names_every_observed_value_over_one() {
    let r = measured(FakeDevice::new(vec![cart()]).with_perf());
    r.fake.queue_perf(perf_reading(20, 5, 48, 262));
    let held = r
        .ok(json!({"that": "perf", "jank": 30, "slow_ui": 10, "worst_ms": 50, "mem_mb": 300}))
        .await;
    assert_eq!(
        held["summary"],
        "asserted perf of com.example: jank 25% <= 30%, slow ui 10% <= 10%, worst frame 48 ms <= 50 ms, memory 262 MB <= 300 MB (20 frames)",
        "{held}"
    );
    r.fake.queue_perf(perf_reading(20, 5, 48, 262));
    let e = r
        .fails(json!({"that": "perf", "jank": 5, "worst_ms": 32, "mem_mb": 250}))
        .await;
    assert_eq!(e.code, -32032, "{e:?}");
    assert_eq!(
        e.message,
        "assert failed: perf of com.example is over its limits: jank 25% > 5% (5 of 20 frames), worst frame 48 ms > 32 ms, memory 262 MB > 250 MB"
    );
    assert_eq!(e.data["kind"], "perf");
    assert_eq!(e.data["expected"], "jank<=5, worst_ms<=32, mem_mb<=250");
    assert_eq!(e.data["actual"], "jank=25, worst_ms=48, mem_mb=262");
    assert_eq!(e.data["waited_ms"], 0);
    let reads: Vec<Call> = r
        .fake
        .calls()
        .into_iter()
        .filter(|c| matches!(c, Call::Perf(..)))
        .collect();
    assert_eq!(
        reads,
        vec![Call::Perf(AppId("com.example".into()), false); 2],
        "an assert reads the counters and leaves them counting"
    );
}

fn stored(entries: &[(&str, &str)], files: &[&str]) -> Snapshot {
    let mut s = Snapshot::default();
    s.preferences.insert(
        "settings".into(),
        entries
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    );
    for f in files {
        s.files.insert(
            f.to_string(),
            File {
                size: 7,
                modified: 1,
            },
        );
    }
    s
}

const JWT: &str = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiI0MiJ9.c2lnbmF0dXJlLWJ5dGVz";

#[tokio::test(start_paused = true)]
async fn assert_storage_holds_the_apps_data_to_the_baseline_and_names_what_changed() {
    let r = measured(FakeDevice::new(vec![cart()]).with_storage());
    r.fake.set_storage(stored(&[("dark_mode", "false")], &[]));
    let e = r.fails(json!({"that": "storage", "clean": true})).await;
    assert_eq!(e.data["code_name"], "refused", "{e:?}");
    assert!(
        e.message.contains("storage com.example --begin")
            && e.message.contains("nothing was checked"),
        "{}",
        e.message
    );
    r.d.call("s", "storage", json!({"app": "com.example", "begin": true}))
        .await
        .unwrap();
    let held = r.ok(json!({"that": "storage", "clean": true})).await;
    assert_eq!(
        held["summary"], "asserted the storage of com.example is as it was at the baseline",
        "{held}"
    );
    r.fake.set_storage(stored(
        &[("dark_mode", "true"), ("auth_token", JWT), ("note", "tea")],
        &["files/receipt.txt"],
    ));
    let e = r.fails(json!({"that": "storage", "clean": true})).await;
    assert_eq!(e.code, -32032, "{e:?}");
    assert_eq!(
        e.message,
        "assert failed: the storage of com.example changed since the baseline: pref settings auth_token: added •••(58); pref settings dark_mode: false -> true; pref settings note: added tea; file files/receipt.txt: added (7 B)"
    );
    assert_eq!(e.data["kind"], "storage");
    let e = r.fails(json!({"that": "storage", "max_added": 2})).await;
    assert_eq!(
        e.message,
        "assert failed: com.example added 3 entries since the baseline where at most 2 are allowed: pref settings auth_token; pref settings note; file files/receipt.txt"
    );
    r.ok(json!({"that": "storage", "max_added": 3})).await;
    r.fake
        .set_storage(stored(&[("dark_mode", "false"), ("note", "tea")], &[]));
    let held = r.ok(json!({"that": "storage", "max_added": 3})).await;
    assert_eq!(
        held["summary"], "asserted com.example added 1 entry since the baseline, at most 3",
        "{held}"
    );
    r.fake.set_storage(stored(
        &[("dark_mode", "true"), ("auth_token", JWT), ("note", "tea")],
        &["files/receipt.txt"],
    ));
    let e = r
        .fails(json!({"that": "storage", "no_secrets": true}))
        .await;
    assert_eq!(
        e.message,
        "assert failed: com.example wrote what looks like a secret since the baseline: pref settings auth_token: added •••(58)"
    );
    assert!(!e.message.contains("eyJhbGci"), "{}", e.message);
}

#[tokio::test(start_paused = true)]
async fn assert_storage_no_secrets_finds_a_typed_secret_kept_under_an_ordinary_key() {
    let r = measured(FakeDevice::new(vec![cart()]).with_storage());
    r.fake.set_storage(stored(&[], &[]));
    r.d.call("s", "storage", json!({"app": "com.example", "begin": true}))
        .await
        .unwrap();
    r.d.call(
        "s",
        "shell",
        json!({"command": "login tiger-lily-77", "secret": true, "settle": false}),
    )
    .await
    .unwrap();
    r.fake
        .set_storage(stored(&[("last_input", "login tiger-lily-77")], &[]));
    let e = r
        .fails(json!({"that": "storage", "no_secrets": true}))
        .await;
    assert!(
        e.message.contains("pref settings last_input: added"),
        "{}",
        e.message
    );
    assert!(!e.message.contains("tiger-lily-77"), "{}", e.message);
    r.fake.set_storage(stored(&[("last_screen", "cart")], &[]));
    r.ok(json!({"that": "storage", "no_secrets": true})).await;
}

fn shop(label: &str) -> RawTree {
    screen(&[
        &format!(
            r#"{{"p":0,"w":1,"cls":"android.widget.TextView","text":"{label}","b":[0,20,360,60],"f":"vVe"}}"#
        ),
        r#"{"p":0,"w":1,"cls":"android.widget.Button","text":"Next","b":[0,300,360,360],"f":"vVe","a":["tap"]}"#,
    ])
}

const THREE_TAPS: &str = concat!(
    r#"{"method":"act","params":{"action":{"kind":"tap","target":{"text":"Next"}}},"summary":"tapped \"Next\""}"#,
    "\n",
    r#"{"method":"act","params":{"action":{"kind":"tap","target":{"text":"Next"}}},"summary":"tapped \"Next\""}"#,
    "\n",
    r#"{"method":"act","params":{"action":{"kind":"tap","target":{"text":"Next"}}},"summary":"tapped \"Next\""}"#,
    "\n"
);

fn taps(fake: &FakeDevice) -> usize {
    fake.calls()
        .iter()
        .filter(|c| matches!(c, Call::Gesture(_)))
        .count()
}

/// A shop whose nth tap shows the nth label, and the last of them from then on.
fn walking(fake: FakeDevice, labels: &'static [&'static str]) -> Rig {
    let r = measured(fake);
    let seen = std::sync::atomic::AtomicUsize::new(0);
    r.fake.on_gesture(move |_| {
        let n = seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Some(vec![shop(labels[n.min(labels.len() - 1)])])
    });
    std::fs::write(r.home.path().join("walk.steps"), THREE_TAPS).unwrap();
    r
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replay_invariant_is_held_after_every_step_and_fails_at_the_first_step_that_breaks_it() {
    let r = walking(
        FakeDevice::new(vec![shop("Home")]),
        &["Cart", "Error", "Done"],
    );
    let socket = r.serve().await;
    let (code, out, err) = r
        .cli(
            &socket,
            &[
                "replay",
                "walk.steps",
                "--invariant",
                "no-text:Error",
                "--invariant",
                "text:Next",
            ],
        )
        .await;
    assert_eq!(code, Some(6), "{out}{err}");
    assert!(
        err.contains(
            "step 2 of 3 (tap \"Next\") failed: invariant `no-text:Error` broke after it: "
        ) && err.contains("\"Error\" is on the screen"),
        "{err}"
    );
    assert_eq!(taps(&r.fake), 2, "nothing ran after the step that broke it");

    let r = walking(
        FakeDevice::new(vec![shop("Home")]),
        &["Cart", "Pay", "Done"],
    );
    let socket = r.serve().await;
    let (code, out, err) = r
        .cli(
            &socket,
            &[
                "replay",
                "walk.steps",
                "--invariant",
                "no-text:Error",
                "--invariant",
                "audit",
            ],
        )
        .await;
    assert_eq!(code, Some(0), "{out}{err}");
    assert!(out.contains("2 invariants held after each step"), "{out}");
    let (code, out, err) = r.cli(&socket, &["save", "after.steps"]).await;
    assert_eq!(code, Some(0), "{out}{err}");
    let saved = std::fs::read_to_string(r.home.path().join("after.steps")).unwrap();
    assert!(
        !saved.contains("no-text") && !saved.contains("audit"),
        "an invariant is not a step: {saved}"
    );
}

/// The timer a wait for the screen falls back on where the device pushes nothing (decision D381): an answer sooner
/// than this can only have come from the screen itself.
const TIMER: Duration = Duration::from_millis(200);

/// A screen whose one line of text is `text`.
fn screen_with(text: &str) -> RawTree {
    let node = format!(
        r#"{{"p":0,"w":1,"cls":"android.widget.TextView","text":"{text}","b":[0,20,360,60],"f":"vVe"}}"#
    );
    screen(&[node.as_str()])
}

/// A frame that moved more than a caret or a spinner: a list dragged, a screen coming in.
fn changed(seq: u64) -> FrameRef {
    FrameRef {
        seq,
        shown_by: None,
        device_us: None,
        changed_area_pt2: 10_000.0,
        changed_box: Some(Rect {
            x: 0.0,
            y: 100.0,
            w: 360.0,
            h: 300.0,
        }),
    }
}

#[tokio::test(start_paused = true)]
async fn an_assert_answers_a_window_change_before_the_poll_that_would_have_followed_it() {
    let r = rig(screen_with("Paying"), None);
    let fake = r.fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        fake.set_tree(screen_with("Paid"));
        fake.emit(DeviceEvent::WindowChanged { package: None });
    });
    let began = tokio::time::Instant::now();
    let ok = r
        .ok(json!({"that": "text", "text": "Paid", "timeout_ms": 5000}))
        .await;
    let took = began.elapsed();
    assert_eq!(ok["summary"], "asserted \"Paid\" is on the screen", "{ok}");
    assert!(
        took >= Duration::from_millis(40),
        "the assert passed before the screen changed: {took:?}"
    );
    assert!(
        took < TIMER,
        "the assert waited for the poll that would have come next: {took:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn an_assert_answers_a_frame_before_the_poll_that_would_have_followed_it() {
    let r = rig(screen_with("Paying"), None);
    let fake = r.fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        fake.set_tree(screen_with("Paid"));
        fake.push_frame(changed(1));
    });
    let began = tokio::time::Instant::now();
    let ok = r
        .ok(json!({"that": "text", "text": "Paid", "timeout_ms": 5000}))
        .await;
    let took = began.elapsed();
    assert_eq!(ok["summary"], "asserted \"Paid\" is on the screen", "{ok}");
    assert!(
        took < TIMER,
        "a device that pushes frames but no window events left the assert on its timer: {took:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn an_assert_answers_a_change_whose_window_events_the_channel_dropped() {
    let r = rig(screen_with("Paying"), None);
    let fake = r.fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        fake.set_tree(screen_with("Paid"));
        for _ in 0..70 {
            fake.emit(DeviceEvent::WindowChanged { package: None });
        }
    });
    let began = tokio::time::Instant::now();
    let ok = r
        .ok(json!({"that": "screen", "text": "Paid", "timeout_ms": 5000}))
        .await;
    let took = began.elapsed();
    assert_eq!(ok["summary"], "asserted the screen is \"Paid\"", "{ok}");
    assert!(
        took < TIMER,
        "an event the channel dropped left the assert on its timer: {took:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn an_assert_on_a_device_that_says_nothing_reads_on_the_wait_itself_and_ends_at_its_deadline()
{
    let r = rig(screen_with("Paying"), None);
    let began = tokio::time::Instant::now();
    let e = r
        .fails(json!({"that": "text", "text": "Receipt", "timeout_ms": 450}))
        .await;
    let took = began.elapsed();
    assert_eq!(e.code, -32032, "{e:?}");
    assert!(e.data["waited_ms"].as_u64().unwrap() >= 450, "{e:?}");
    assert!(
        took < Duration::from_millis(600),
        "the wait went past its own deadline to the poll after it: {took:?}"
    );
    let reads = r.fake.tree_reads();
    assert!(
        reads <= 4,
        "{reads} reads in 450 ms on a device that pushed nothing"
    );
}

#[tokio::test(start_paused = true)]
async fn a_screen_that_never_stops_drawing_does_not_make_the_assert_read_after_read() {
    let r = rig(screen_with("Paying"), None);
    let fake = r.fake.clone();
    let drawn = tokio::spawn(async move {
        for seq in 1..=25 {
            tokio::time::sleep(Duration::from_millis(16)).await;
            fake.push_frame(changed(seq));
        }
    });
    let e = r
        .fails(json!({"that": "text", "text": "Receipt", "timeout_ms": 400}))
        .await;
    drawn.await.unwrap();
    assert_eq!(e.code, -32032, "{e:?}");
    let reads = r.fake.tree_reads();
    assert!(
        reads * 2 < 25,
        "{reads} reads for the 25 frames that woke the wait: a read followed each frame"
    );
}

#[tokio::test(start_paused = true)]
async fn an_assert_ends_when_the_device_goes_away_instead_of_waiting_out_its_timer() {
    let r = rig(screen_with("Paying"), None);
    let fake = r.fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        fake.emit(DeviceEvent::Gone);
    });
    let began = tokio::time::Instant::now();
    let e = r
        .fails(json!({"that": "text", "text": "Paid", "timeout_ms": 5000}))
        .await;
    let took = began.elapsed();
    assert_eq!(
        e.code, -32003,
        "a device gone, not an assertion that did not hold: {e:?}"
    );
    assert!(
        took < TIMER,
        "the assert waited out its timer on a device that went away: {took:?}"
    );
}
