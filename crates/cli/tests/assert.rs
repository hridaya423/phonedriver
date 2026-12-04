use std::sync::Arc;

use crate::fakes::OneDevice;
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::{AppId, Device, Image, ImageFormat};
use phonedriver_core::geometry::{Rect, Scale};
use phonedriver_core::perf::Reading;
use phonedriver_core::raw::RawTree;
use phonedriver_core::requests::Outcome;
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

pub(crate) fn with_bar(bar: u32) -> RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"bar":{bar},"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn without_a_bar() -> RawTree {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}]}"#;
    RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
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
async fn a_text_that_is_not_there_yet_is_waited_for_and_one_that_never_comes_says_how_long() {
    let r = rig(cart(), None);
    let fake = r.fake.clone();
    let late = async {
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        fake.set_tree(screen(&[
            r#"{"p":0,"w":1,"cls":"android.widget.TextView","text":"Receipt","b":[0,20,360,60],"f":"vVe"}"#,
        ]));
    };
    let (got, ()) = tokio::join!(
        r.d.call("s", "assert", json!({"that": "text", "text": "Receipt"})),
        late
    );
    got.expect("it came within the 5 s");
    let e = r.fails(json!({"that": "text", "text": "Basket"})).await;
    assert!(e.message.ends_with("(waited 5.0 s)"), "{}", e.message);
    assert_eq!(e.data["waited_ms"], 5000);
}

#[tokio::test(start_paused = true)]
async fn a_value_is_read_like_a_check_waits_for_and_names_what_it_shows_instead() {
    let r = rig(cart(), None);
    let ok = r
        .ok(json!({"that": "value", "target": {"text": "Total"}, "equals": "€24.99"}))
        .await;
    assert_eq!(ok["summary"], "asserted \"Total\" = \"€24.99\"");
    let e = r
        .fails(json!({"that": "value", "target": {"text": "Total"}, "equals": "€19.99", "timeout_ms": 0}))
        .await;
    assert_eq!(e.code, -32032, "{e:?}");
    assert_eq!(
        e.message,
        "assert failed: \"Total\" shows \"€24.99\", not \"€19.99\""
    );
    assert_eq!(e.data["kind"], "value");
    assert_eq!(e.data["actual"], "\"€24.99\"");
    let saved = r.d.call("s", "journal", json!({})).await.unwrap();
    assert_eq!(saved["steps"][0]["params"]["that"], "value", "{saved}");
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

/// `ok 1 step · not settled after 0ms` headed every assert, check and wait made as a batch step (how MCP makes them),
/// which read as a warning when nothing had acted.
#[tokio::test(flavor = "multi_thread")]
async fn a_batch_that_only_reads_the_screen_says_nothing_of_settling() {
    let r = rig(cart(), None);
    let socket = r.serve().await;
    for step in ["check Total", "wait Cart"] {
        let (code, out, err) = r.cli(&socket, &["batch", step]).await;
        assert_eq!(code, Some(0), "{step}: {out}{err}");
        let head = out.lines().next().unwrap_or_default();
        assert!(
            head == "ok 1 step" || head == "ok 1 step · new screen",
            "{step}: {out}"
        );
    }
}

#[test]
fn a_failed_assertion_exits_6_apart_from_a_run_that_could_not_run() {
    let failed = phonedriver::client::Failure::Rpc(RpcError::new(
        -32032,
        "assert failed: x",
        json!({"kind": "text", "expected": "e", "actual": "a", "waited_ms": 7, "step": 3}),
    ));
    assert_eq!(failed.exit_code(), 6);
    let one = failed.assertions().unwrap();
    assert_eq!(one["ok"], false);
    assert_eq!(one["assertions"][0]["kind"], "text");
    assert_eq!(one["assertions"][0]["waited_ms"], 7);
    assert_eq!(one["assertions"][0]["step"], 3);
    let gone = phonedriver::client::Failure::Rpc(RpcError::new(-32003, "gone", json!({})));
    assert_eq!(gone.exit_code(), 4);
    assert!(gone.assertions().is_none());
}

#[tokio::test(start_paused = true)]
async fn a_text_that_must_be_absent_fails_naming_the_element_that_holds_it() {
    let r = rig(cart(), None);
    let ok = r.ok(json!({"that": "no-text", "text": "Error"})).await;
    assert_eq!(ok["summary"], "asserted \"Error\" is not on the screen");
    let e = r.fails(json!({"that": "no-text", "text": "Pay"})).await;
    assert!(
        e.message
            .starts_with("assert failed: \"Pay\" is on the screen: "),
        "{}",
        e.message
    );
    assert!(e.message.contains("\"Pay now\""), "{}", e.message);
}

#[tokio::test(start_paused = true)]
async fn a_landmark_is_a_label_that_is_the_whole_text_and_either_of_two_texts_will_do() {
    let r = rig(cart(), None);
    r.ok(json!({"that": "screen", "text": "Cart"})).await;
    r.ok(json!({"that": "screen", "text": "Basket|Cart"})).await;
    let e = r
        .fails(json!({"that": "screen", "text": "Pay", "timeout_ms": 0}))
        .await;
    assert!(
        e.message.contains("only inside \"Pay now\""),
        "{}",
        e.message
    );
    let e = r
        .fails(json!({"that": "screen", "text": "Receipt", "timeout_ms": 0}))
        .await;
    assert!(e.message.contains("no label"), "{}", e.message);
}

#[tokio::test(start_paused = true)]
async fn the_audit_passes_a_screen_with_no_findings_and_lists_the_findings_of_another() {
    let r = rig(cart(), None);
    let ok = r.ok(json!({"that": "audit"})).await;
    assert_eq!(
        ok["summary"],
        "asserted no unnamed controls or small tap targets"
    );
    let bad = rig(
        screen(&[
            r#"{"p":0,"w":1,"cls":"android.widget.ImageButton","b":[8,300,56,348],"f":"vVe","a":["tap"]}"#,
        ]),
        None,
    );
    let e = bad.fails(json!({"that": "audit"})).await;
    assert!(
        e.message
            .starts_with("assert failed: the audit found 1 finding"),
        "{}",
        e.message
    );
}

#[tokio::test(start_paused = true)]
async fn net_clean_fails_on_a_failed_request_and_net_seen_looks_for_one_by_its_path() {
    let r = rig(cart(), None);
    let log = r.fake.request_log();
    log.began(
        "1",
        "GET",
        "https://shop.test/api/cart",
        "https://shop.test/",
    );
    log.ended(
        "1",
        Outcome::Status(200),
        std::time::Duration::from_millis(40),
    );
    r.ok(json!({"that": "net-clean"})).await;
    r.ok(json!({"that": "net-seen", "text": "/api/cart"})).await;
    let e = r
        .fails(json!({"that": "net-seen", "text": "/api/checkout", "timeout_ms": 0}))
        .await;
    assert!(
        e.message
            .starts_with("assert failed: no request with \"/api/checkout\" was seen"),
        "{}",
        e.message
    );
    log.began(
        "2",
        "POST",
        "https://shop.test/api/checkout",
        "https://shop.test/",
    );
    log.ended(
        "2",
        Outcome::Status(422),
        std::time::Duration::from_millis(310),
    );
    let e = r.fails(json!({"that": "net-clean"})).await;
    assert!(
        e.message.contains("POST /api/checkout 422 in 310 ms"),
        "{}",
        e.message
    );
}

#[tokio::test(start_paused = true)]
async fn net_on_a_device_that_cannot_see_requests_is_refused_and_says_where_it_can() {
    let home = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeDevice::new(vec![cart()]));
    let device: Arc<dyn Device> = fake;
    let d = Daemon::new(
        Arc::new(OneDevice(device)),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    let e = d
        .call("s", "assert", json!({"that": "net-clean"}))
        .await
        .unwrap_err();
    assert!(
        e.message.contains("requests cannot be seen"),
        "{}",
        e.message
    );
}

#[tokio::test(start_paused = true)]
async fn net_on_an_app_started_without_net_checks_nothing_and_says_how_to_start_it() {
    let home = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeDevice::new(vec![cart()]).with_watched_launches());
    fake.install(&[("com.example", "Shop")]);
    fake.set_foreground(Some(AppId("com.example".into())));
    let device: Arc<dyn Device> = fake;
    let d = Daemon::new(
        Arc::new(OneDevice(device)),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    for that in [
        json!({"that": "net-clean"}),
        json!({"that": "net-seen", "text": "/api/cart", "timeout_ms": 0}),
    ] {
        let e = d.call("s", "assert", that).await.unwrap_err();
        assert!(
            e.message.contains("launch com.example --net")
                && e.message.contains("Nothing was checked"),
            "{}",
            e.message
        );
    }
    d.call(
        "s",
        "act",
        json!({"action": {"kind": "launch", "app": "Shop"}, "expect": ["net"]}),
    )
    .await
    .unwrap();
    let ok = d
        .call("s", "assert", json!({"that": "net-clean"}))
        .await
        .unwrap();
    assert!(ok["summary"].as_str().unwrap().contains("0 seen"), "{ok}");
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

#[tokio::test(start_paused = true)]
async fn a_baseline_taken_on_another_screen_says_so_and_a_moving_part_is_left_out() {
    let base = picture(None);
    let r = rig(cart(), Some(picture(None)));
    let e = r
        .fails(
            json!({"that": "pixels", "baseline": "home.png", "baseline_png": base64(&base),
            "baseline_meta": {"size": "1080x2424", "theme": "dark", "os": "Android 17"}}),
        )
        .await;
    assert!(
        e.message
            .contains("baseline was 1080x2424 dark on Android 17, this device is 360x800 dark"),
        "{}",
        e.message
    );
    assert_eq!(e.data["kind"], "pixels");
    let fake = r.fake.clone();
    let spin = async move {
        for i in 0..40u32 {
            fake.set_screenshot(Image {
                width: 360,
                height: 800,
                format: ImageFormat::Png,
                bytes: picture(Some((100 + (i % 2) * 120, 400))),
            });
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    };
    let (got, ()) = tokio::join!(
        r.d.call(
            "s",
            "assert",
            json!({"that": "pixels", "baseline": "home.png", "baseline_png": base64(&base)})
        ),
        spin
    );
    got.expect("a part that moves between the pictures is left out");
}

#[tokio::test(start_paused = true)]
async fn a_clock_in_the_status_bar_is_left_out_though_no_reply_showed_where_the_bar_ends() {
    let base = picture(None);
    let clock = png(360, 800, |x, y| {
        if (20..80).contains(&x) && (10..40).contains(&y) {
            255
        } else {
            20
        }
    });
    let r = rig(with_bar(48), Some(clock));
    let ok = r
        .ok(json!({"that": "pixels", "baseline": "home.png", "baseline_png": base64(&base)}))
        .await;
    assert!(
        ok["summary"].as_str().unwrap().contains("(0.0% differs"),
        "{ok}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_device_that_does_not_say_where_its_status_bar_ends_is_held_by_a_region_only() {
    let base = picture(None);
    let r = rig(with_bar(0), Some(picture(None)));
    let whole = json!({"that": "pixels", "baseline": "home.png", "baseline_png": base64(&base)});
    let e = r.fails(whole).await;
    assert!(
        e.message.contains("does not say where its status bar ends")
            && e.message.contains("--region x,y,w,h")
            && e.message.contains("360x800"),
        "{}",
        e.message
    );
    r.ok(
        json!({"that": "pixels", "baseline": "home.png", "baseline_png": base64(&base),
                "region": [0, 100, 360, 600]}),
    )
    .await;
}

#[tokio::test(start_paused = true)]
async fn the_bars_a_device_names_beside_its_tree_are_left_out_of_pixels() {
    let base = picture(None);
    let clock_and_home_indicator = png(360, 800, |x, y| {
        if (20..80).contains(&x) && ((10..40).contains(&y) || (780..790).contains(&y)) {
            255
        } else {
            20
        }
    });
    let bar = |y, h| Rect {
        x: 0.0,
        y,
        w: 360.0,
        h,
    };
    let fake = FakeDevice::new(vec![without_a_bar()])
        .with_system_bars(vec![bar(0.0, 48.0), bar(766.0, 34.0)])
        .with_screenshot(Image {
            width: 360,
            height: 800,
            format: ImageFormat::Png,
            bytes: clock_and_home_indicator,
        });
    let home = tempfile::tempdir().unwrap();
    let device: Arc<dyn Device> = Arc::new(fake);
    let d = Daemon::new(
        Arc::new(OneDevice(device)),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    let ok = d
        .call(
            "s",
            "assert",
            json!({"that": "pixels", "baseline": "home.png", "baseline_png": base64(&base)}),
        )
        .await
        .unwrap();
    assert!(
        ok["summary"].as_str().unwrap().contains("(0.0% differs"),
        "{ok}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_screenshot_names_the_status_bar_a_device_knows_beside_its_tree() {
    let bar = |y, h| Rect {
        x: 0.0,
        y,
        w: 360.0,
        h,
    };
    let fake = FakeDevice::new(vec![without_a_bar()])
        .with_system_bars(vec![bar(0.0, 48.0), bar(766.0, 34.0)])
        .with_screenshot(Image {
            width: 720,
            height: 1600,
            format: ImageFormat::Png,
            bytes: png(720, 1600, |_, _| 20),
        });
    let home = tempfile::tempdir().unwrap();
    let device: Arc<dyn Device> = Arc::new(fake);
    let d = Daemon::new(
        Arc::new(OneDevice(device)),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    d.call("s", "snapshot", json!({})).await.unwrap();
    let shot = d
        .call("s", "screenshot", json!({"inline": true}))
        .await
        .unwrap();
    assert_eq!(shot["status_bar"], 96, "{shot}");
}

/// A Simulator draws its home indicator when it likes: a replay on the build that kept the screens reported a changed
/// region, so `replay --screens` leaves that strip out, as `assert pixels` does (D692).
#[tokio::test(flavor = "multi_thread")]
async fn replay_screens_leaves_out_a_strip_the_system_draws_along_the_bottom() {
    let shot = |indicator: bool| Image {
        width: 360,
        height: 800,
        format: ImageFormat::Png,
        bytes: png(360, 800, |x, y| {
            if indicator && (110..250).contains(&x) && (784..790).contains(&y) {
                90
            } else {
                240
            }
        }),
    };
    let strip = Rect {
        x: 0.0,
        y: 766.0,
        w: 360.0,
        h: 34.0,
    };
    let fake = Arc::new(
        FakeDevice::new(vec![without_a_bar()])
            .with_system_bars(vec![strip])
            .with_screenshot(shot(false)),
    );
    let device: Arc<dyn Device> = fake.clone();
    let (home, socket) = crate::replay::served_from(Arc::new(OneDevice(device))).await;
    let steps = home.path().join("run.steps");
    let kept = home.path().join("kept");
    let (steps, kept) = (steps.to_str().unwrap(), kept.to_str().unwrap());
    for args in [&["press", "back"][..], &["save", steps]] {
        let (ok, shown) = crate::replay::run(&home, &socket, args).await;
        assert!(ok, "{shown}");
    }
    let saved = std::fs::read_to_string(steps).unwrap();
    std::fs::write(steps, saved.replace("\"changed\":true,", "")).unwrap();
    let replay = ["replay", steps, "--screens", kept];
    let (ok, shown) = crate::replay::run(&home, &socket, &replay).await;
    assert!(ok && shown.contains("kept 1 screen"), "{shown}");
    fake.set_screenshot(shot(true));
    let (ok, shown) = crate::replay::run(&home, &socket, &replay).await;
    assert!(ok && !shown.contains("changed, no text"), "{shown}");
}

#[tokio::test(start_paused = true)]
async fn with_no_baseline_the_assertion_says_how_to_keep_one_and_update_returns_the_screen() {
    let r = rig(cart(), Some(picture(None)));
    let e = r
        .fails(json!({"that": "pixels", "baseline": "home.png"}))
        .await;
    assert!(
        e.message.contains("no baseline") && e.message.contains("--update"),
        "{}",
        e.message
    );
    let kept = r
        .ok(json!({"that": "pixels", "baseline": "home.png", "update": true}))
        .await;
    assert!(kept["data_b64"].as_str().map(str::len).unwrap_or(0) > 0);
    assert!(
        kept["summary"]
            .as_str()
            .unwrap()
            .starts_with("kept the screen as home.png")
    );
}

#[tokio::test(start_paused = true)]
async fn a_passed_assertion_is_kept_as_a_step_and_the_baseline_picture_is_not() {
    let base = picture(None);
    let r = rig(cart(), Some(picture(None)));
    r.ok(json!({"that": "text", "text": "Cart"})).await;
    r.ok(json!({"that": "pixels", "baseline": "home.png", "baseline_png": base64(&base)}))
        .await;
    let saved = r.d.call("s", "journal", json!({})).await.unwrap();
    let steps = saved["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 2, "{saved}");
    assert_eq!(steps[0]["method"], "assert");
    assert_eq!(steps[0]["params"], json!({"that": "text", "text": "Cart"}));
    assert_eq!(steps[1]["params"]["baseline"], "home.png");
    assert!(steps[1]["params"].get("baseline_png").is_none(), "{saved}");
    assert!(!saved.to_string().contains(&base64(&base)));
    let _ = &r.home;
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

#[tokio::test(start_paused = true)]
async fn on_a_simulator_a_tap_that_ends_the_apps_process_is_a_crash_before_any_report_of_it() {
    for (running, crashed) in [(false, true), (true, false)] {
        let fake = Arc::new(FakeDevice::new(vec![cart()]).with_id("sim:ABCD"));
        fake.on_gesture(|_| {
            Some(vec![screen_of(
                "com.apple.springboard",
                r#"{"p":0,"w":1,"cls":"android.widget.TextView","text":"Fitness","b":[0,20,360,60],"f":"vVe"}"#,
            )])
        });
        fake.set_foreground(Some(AppId("com.example".into())));
        if running {
            fake.set_running(&["com.example"]);
        }
        let home = tempfile::tempdir().unwrap();
        let device: Arc<dyn Device> = fake;
        let d = Daemon::new(
            Arc::new(OneDevice(device)),
            Config {
                home: home.path().to_path_buf(),
            },
        );
        d.call("s", "snapshot", json!({})).await.unwrap();
        let r = d
            .call(
                "s",
                "act",
                json!({"action": {"kind": "tap", "target": {"text": "Total"}}}),
            )
            .await
            .unwrap();
        assert_eq!(
            r["crashed"]["what"]
                .as_str()
                .is_some_and(|w| w.contains("process ended")),
            crashed,
            "running={running}: {r}"
        );
    }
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

#[tokio::test(start_paused = true)]
async fn assert_perf_refuses_what_it_cannot_check_instead_of_passing_it() {
    let r = measured(FakeDevice::new(vec![cart()]).with_perf());
    let unread = Reading {
        frames: 0,
        janky: 0,
        worst_ms: 0,
        slow_ui: 0,
        frames_unread: Some("a Simulator keeps no frame times per app"),
        ..perf_reading(0, 0, 0, 90)
    };
    r.fake.queue_perf(unread);
    let e = r.fails(json!({"that": "perf", "jank": 5})).await;
    assert_eq!(e.data["code_name"], "refused", "{e:?}");
    assert!(
        e.message
            .contains("a Simulator keeps no frame times per app")
            && e.message.contains("nothing was checked"),
        "{}",
        e.message
    );
    r.fake.queue_perf(unread);
    let held = r.ok(json!({"that": "perf", "mem_mb": 100})).await;
    assert_eq!(
        held["summary"], "asserted perf of com.example: memory 90 MB <= 100 MB",
        "{held}"
    );
    r.fake.queue_perf(Reading {
        memory_kb: None,
        ..perf_reading(10, 0, 8, 1)
    });
    let e = r.fails(json!({"that": "perf", "mem_mb": 100})).await;
    assert!(e.message.contains("memory"), "{}", e.message);
    assert_eq!(e.data["code_name"], "refused");
    let e = r.fails(json!({"that": "perf"})).await;
    assert!(e.message.contains("at least one limit"), "{}", e.message);
    let blind = measured(FakeDevice::new(vec![cart()]));
    let e = blind.fails(json!({"that": "perf", "mem_mb": 100})).await;
    assert_eq!(e.data["code_name"], "unsupported", "{e:?}");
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

#[tokio::test(flavor = "multi_thread")]
async fn a_perf_invariant_measures_each_step_and_names_the_step_that_went_over() {
    let r = walking(
        FakeDevice::new(vec![shop("Home")]).with_perf(),
        &["Cart", "Pay", "Done"],
    );
    for (janky, mem) in [(0, 100), (9, 100)] {
        r.fake.queue_perf(perf_reading(0, 0, 0, 100));
        r.fake.queue_perf(perf_reading(10, janky, 20, mem));
        r.fake.queue_perf(perf_reading(10, janky, 20, mem));
    }
    let socket = r.serve().await;
    let (code, out, err) = r
        .cli(
            &socket,
            &[
                "replay",
                "walk.steps",
                "--invariant",
                "perf:jank<=50,mem_mb<=200",
            ],
        )
        .await;
    assert_eq!(code, Some(6), "{out}{err}");
    assert!(
        err.contains("step 2 of 3")
            && err.contains("invariant `perf:jank<=50,mem_mb<=200` broke after it")
            && err.contains("jank 90% > 50% (9 of 10 frames)"),
        "{err}"
    );
    let resets = r
        .fake
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::Perf(_, true)))
        .count();
    assert_eq!(resets, 2, "each step's frames are counted from before it");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_storage_invariant_takes_a_baseline_before_the_first_step_unless_the_session_has_one() {
    let r = walking(
        FakeDevice::new(vec![shop("Home")]).with_storage(),
        &["Cart", "Pay", "Done"],
    );
    r.fake.set_storage(stored(&[("old_token", JWT)], &[]));
    let fake = Arc::downgrade(&r.fake);
    let seen = std::sync::atomic::AtomicUsize::new(0);
    r.fake.on_gesture(move |_| {
        let n = seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if n == 2 {
            fake.upgrade()
                .unwrap()
                .set_storage(stored(&[("old_token", JWT), ("api_key", "abc123")], &[]));
        }
        Some(vec![shop(["Cart", "Pay", "Done"][n.min(2)])])
    });
    let socket = r.serve().await;
    let (code, out, err) = r
        .cli(
            &socket,
            &["replay", "walk.steps", "--invariant", "storage:no-secrets"],
        )
        .await;
    assert_eq!(code, Some(6), "{out}{err}");
    assert!(
        err.contains("step 3 of 3")
            && err.contains("invariant `storage:no-secrets` broke after it")
            && err.contains("pref settings api_key: added •••(6)"),
        "{err}"
    );
    let (code, out, err) = r
        .cli(
            &socket,
            &["replay", "walk.steps", "--invariant", "storage:clean"],
        )
        .await;
    assert_eq!(
        code,
        Some(6),
        "the session's own baseline is the one compared: {out}{err}"
    );
    assert!(err.contains("step 1 of 3"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn assert_perf_and_storage_are_typed_as_words_and_a_wrong_one_says_what_they_are() {
    let r = measured(FakeDevice::new(vec![cart()]).with_perf().with_storage());
    r.fake.set_storage(stored(&[], &[]));
    let socket = r.serve().await;
    r.fake.queue_perf(perf_reading(20, 5, 48, 262));
    let (code, out, err) = r
        .cli(
            &socket,
            &["assert", "perf", "jank<=30", "worst_ms=50", "mem_mb<=300"],
        )
        .await;
    assert_eq!(code, Some(0), "{out}{err}");
    r.fake.queue_perf(perf_reading(20, 5, 48, 262));
    let (code, out, err) = r.cli(&socket, &["assert", "perf", "mem_mb<=250"]).await;
    assert_eq!(code, Some(6), "{out}{err}");
    assert!(err.contains("memory 262 MB > 250 MB"), "{err}");
    let (code, _, _) = r.cli(&socket, &["storage", "com.example", "--begin"]).await;
    assert_eq!(code, Some(0));
    let (code, out, err) = r
        .cli(&socket, &["assert", "storage", "max-added=0", "no-secrets"])
        .await;
    assert_eq!(code, Some(0), "{out}{err}");
    let (code, out, err) = r.cli(&socket, &["assert", "storage", "clean"]).await;
    assert_eq!(code, Some(0), "{out}{err}");
    for (words, wanted) in [
        (&["assert", "perf"][..], "assert perf takes"),
        (&["assert", "perf", "fps>=60"], "assert perf takes"),
        (&["assert", "perf", "jank<=x"], "assert perf takes"),
        (&["assert", "storage"], "assert storage takes"),
        (&["assert", "storage", "dirty"], "assert storage takes"),
        (
            &["replay", "x.steps", "--invariant", "bogus"],
            "is not an invariant",
        ),
        (
            &["replay", "x.steps", "--invariant", "perf:"],
            "assert perf takes",
        ),
    ] {
        let (code, out, err) = r.cli(&socket, words).await;
        assert_ne!(code, Some(0), "{words:?}: {out}{err}");
        assert!(err.contains(wanted), "{words:?}: {err}");
    }
    let (code, out, err) = r.cli(&socket, &["save", "held.steps"]).await;
    assert_eq!(code, Some(0), "{out}{err}");
    let saved = std::fs::read_to_string(r.home.path().join("held.steps")).unwrap();
    assert!(
        saved.contains(r#""that":"perf""#) && saved.contains(r#""max_added":0"#),
        "{saved}"
    );
}
