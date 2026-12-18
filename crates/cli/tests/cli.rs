use crate::fakes;

use std::path::PathBuf;
use std::sync::Arc;

use assert_cmd::Command;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

const DEVICES: &str = "emulator-5554          device product:sdk_gphone64_x86_64 model:Pixel_9 device:emu64xa transport_id:5\n";

#[test]
fn a_secret_on_the_command_line_is_a_usage_error_and_nothing_is_typed() {
    let out = Command::cargo_bin("phonedriver")
        .unwrap()
        .args(["type", "--secret", "hunter2"])
        .assert()
        .code(2);
    let stderr = String::from_utf8(out.get_output().stderr.clone()).unwrap();
    assert!(
        stderr.contains("stdin") && stderr.contains("PHONEDRIVER_SECRET"),
        "{stderr}"
    );
}

struct Env {
    home: tempfile::TempDir,
    socket: PathBuf,
    adb: String,
}

impl Env {
    async fn new(devices: &'static str) -> Env {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let adb = format!("tcp:{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    let mut len = [0u8; 4];
                    while s.read_exact(&mut len).await.is_ok() {
                        let n =
                            usize::from_str_radix(std::str::from_utf8(&len).unwrap(), 16).unwrap();
                        let mut cmd = vec![0u8; n];
                        s.read_exact(&mut cmd).await.unwrap();
                        let reply = match String::from_utf8(cmd).unwrap().as_str() {
                            "host:version" => "OKAY00040029".to_string(),
                            "host:devices-l" => format!("OKAY{:04x}{devices}", devices.len()),
                            other if other.starts_with("host:transport:") => {
                                let msg = "no fake transport";
                                format!("FAIL{:04x}{msg}", msg.len())
                            }
                            _ => "FAIL0000".into(),
                        };
                        if s.write_all(reply.as_bytes()).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        let home = tempfile::tempdir().unwrap();
        let socket = if cfg!(windows) {
            PathBuf::from(format!(
                r"\\.\pipe\phonedriver-test-{}-{}",
                std::process::id(),
                home.path().file_name().unwrap().to_string_lossy()
            ))
        } else {
            home.path().join("run").join("d.sock")
        };
        let bin = home.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let xcrun = bin.join("xcrun");
            std::fs::write(&xcrun, "#!/bin/sh\necho '{\"devices\":{}}'\n").unwrap();
            std::fs::set_permissions(&xcrun, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        Env { home, socket, adb }
    }

    fn cmd(&self) -> Command {
        let mut c = Command::cargo_bin("phonedriver").unwrap();
        let path = std::env::join_paths(std::iter::once(self.home.path().join("bin")).chain(
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
        ))
        .unwrap();
        c.env("PHONEDRIVER_HOME", self.home.path())
            .env("PATH", path)
            .env("PHONEDRIVER_SOCKET", &self.socket)
            .env("ADB_SERVER_SOCKET", &self.adb)
            .env("USBMUXD_SOCKET_ADDRESS", "127.0.0.1:1")
            .env_remove("PHONEDRIVER_SESSION")
            .env_remove("PHONEDRIVER_DEVICE");
        c
    }

    async fn rpc(&self, method: &str, params: Value) -> Value {
        let stream = phonedriver::daemon::socket::connect(&self.socket)
            .await
            .unwrap();
        let (read, mut write) = tokio::io::split(stream);
        let req = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        write
            .write_all(format!("{req}\n").as_bytes())
            .await
            .unwrap();
        let mut line = String::new();
        BufReader::new(read).read_line(&mut line).await.unwrap();
        serde_json::from_str(&line).unwrap()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let socket = self.socket.clone();
        let _ = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                if let Ok(stream) = phonedriver::daemon::socket::connect(&socket).await {
                    let (_r, mut w) = tokio::io::split(stream);
                    let _ = w
                        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"shutdown\"}\n")
                        .await;
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            });
        })
        .join();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn json_output_parses_and_matches_the_rpc_result() {
    let env = Env::new(DEVICES).await;
    let out = env.cmd().args(["devices", "--json"]).assert().success();
    let shown: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    let rpc = env.rpc("devices", json!({})).await;
    assert_eq!(shown, rpc["result"]);
    assert_eq!(shown[0]["id"], "android:emulator-5554");
}

const TWO_DEVICES: &str = "emulator-5554          device product:sdk_gphone64_x86_64 model:Pixel_9 device:emu64xa transport_id:5\nemulator-5556          device product:sdk_gphone64_x86_64 model:Pixel_8 device:emu64xa transport_id:6\n";

#[tokio::test(flavor = "multi_thread")]
async fn doctor_probes_only_the_device_it_is_given() {
    let env = Env::new(TWO_DEVICES).await;
    for given in ["android:emulator-5556", "emulator-5556"] {
        let out = env
            .cmd()
            .args(["--device", given, "doctor"])
            .output()
            .unwrap();
        let out = String::from_utf8(out.stdout).unwrap();
        assert!(
            out.contains("agent android:emulator-5556"),
            "{given}: {out}"
        );
        assert!(!out.contains("emulator-5554"), "{given}: {out}");
    }
}

#[cfg(unix)]
#[test]
fn two_daemons_started_at_once_on_a_leftover_socket_leave_one_serving_and_one_that_says_why() {
    use std::io::{BufRead, Read};
    use std::process::{Child, Stdio};
    use std::time::{Duration, Instant};
    struct Reaped([Child; 2]);
    impl Drop for Reaped {
        fn drop(&mut self) {
            for c in &mut self.0 {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }
    let exe = assert_cmd::cargo::cargo_bin("phonedriver");
    for round in 0..20 {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("run").join("daemon.sock");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
        let start = || {
            std::process::Command::new(&exe)
                .env("PHONEDRIVER_HOME", home.path())
                .env_remove("PHONEDRIVER_SOCKET")
                .arg("daemon")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        };
        let mut both = Reaped([start(), start()]);
        let until = Instant::now() + Duration::from_secs(10);
        let loser = loop {
            if let Some(i) = (0..2).find(|&i| both.0[i].try_wait().unwrap().is_some()) {
                break i;
            }
            assert!(
                Instant::now() < until,
                "round {round}: both daemons still run after 10 s"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        let mut why = String::new();
        both.0[loser]
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut why)
            .unwrap();
        assert_eq!(
            both.0[loser].try_wait().unwrap().and_then(|s| s.code()),
            Some(1),
            "round {round}: {why}"
        );
        assert!(
            why.contains("a phonedriver daemon is already listening"),
            "round {round}: {why}"
        );
        let winner = &mut both.0[1 - loser];
        let mut ready = String::new();
        std::io::BufReader::new(winner.stdout.take().unwrap())
            .read_line(&mut ready)
            .unwrap();
        assert_eq!(ready, format!("ready {}\n", winner.id()), "round {round}");
        assert!(
            winner.try_wait().unwrap().is_none(),
            "round {round}: the daemon that bound exited"
        );
        std::os::unix::net::UnixStream::connect(&path)
            .unwrap_or_else(|e| panic!("round {round}: nothing answers the socket: {e}"));
    }
}

async fn fake_daemon(trees: Vec<phonedriver_core::raw::RawTree>) -> (tempfile::TempDir, PathBuf) {
    fake_daemon_on(fakes::pixel_device(trees)).await
}

async fn fake_daemon_on(
    device: Arc<dyn phonedriver_core::device::Device>,
) -> (tempfile::TempDir, PathBuf) {
    let home = tempfile::tempdir().unwrap();
    let daemon = phonedriver::daemon::Daemon::new(
        Arc::new(fakes::OneDevice(device)),
        phonedriver::daemon::Config {
            home: home.path().to_path_buf(),
        },
    );
    let socket = if cfg!(windows) {
        PathBuf::from(format!(
            r"\\.\pipe\phonedriver-test-{}-{}-served",
            std::process::id(),
            home.path().file_name().unwrap().to_string_lossy()
        ))
    } else {
        home.path().join("run").join("d.sock")
    };
    let listener = phonedriver::daemon::socket::listen(&socket).await.unwrap();
    tokio::spawn(daemon.serve_on(listener));
    (home, socket)
}

async fn cli(home: &tempfile::TempDir, socket: &PathBuf, args: &[&str]) -> String {
    let mut c = Command::cargo_bin("phonedriver").unwrap();
    c.env("PHONEDRIVER_HOME", home.path())
        .env("PHONEDRIVER_SOCKET", socket)
        .env_remove("PHONEDRIVER_SESSION")
        .env_remove("PHONEDRIVER_DEVICE")
        .args(args);
    let out = tokio::task::spawn_blocking(move || c.assert().success().get_output().stdout.clone())
        .await
        .unwrap();
    String::from_utf8(out).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn replay_with_screens_keeps_each_steps_screen_then_compares_with_it() {
    let (home, socket) = fake_daemon(vec![fakes::tree(&["One", "Two"])]).await;
    let steps = home.path().join("run.steps");
    let tap = |text: &str| json!({"method": "act", "params": {"action": {"kind": "tap", "target": {"text": text}}}});
    std::fs::write(&steps, format!("{}\n{}\n", tap("One"), tap("Two"))).unwrap();
    let shots = home.path().join("shots");
    let (file, dir) = (steps.to_str().unwrap(), shots.to_str().unwrap());
    let replay = ["replay", file, "--screens", dir];

    let first = cli(&home, &socket, &replay).await;
    assert!(
        first.contains(&format!(
            "\nkept 2 screens in {dir}; a replay with --screens {dir} compares each step's screen with them\n"
        )),
        "{first}"
    );
    for n in ["01.png", "02.png"] {
        assert_eq!(std::fs::read(shots.join(n)).unwrap(), fakes::PNG, "{n}");
    }

    let again = cli(&home, &socket, &replay).await;
    assert!(
        again.contains(&format!("\n2 screens matched those in {dir}\n")),
        "{again}"
    );
    let traces: String = std::fs::read_dir(home.path().join("traces"))
        .unwrap()
        .map(|e| std::fs::read_to_string(e.unwrap().path()).unwrap())
        .collect();
    assert!(
        traces.contains("\"method\":\"act\"") && !traces.contains("\"next\""),
        "a step whose screen is compared waits for the whole screen: {traces}"
    );

    std::fs::remove_file(shots.join("01.png")).unwrap();
    let mut wide = Vec::new();
    let mut encoder = png::Encoder::new(&mut wide, 2, 1);
    encoder.set_color(png::ColorType::Grayscale);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&[0, 0])
        .unwrap();
    std::fs::write(shots.join("02.png"), wide).unwrap();
    let mut c = Command::cargo_bin("phonedriver").unwrap();
    c.env("PHONEDRIVER_HOME", home.path())
        .env("PHONEDRIVER_SOCKET", &socket)
        .env_remove("PHONEDRIVER_SESSION")
        .env_remove("PHONEDRIVER_DEVICE")
        .args(replay);
    let out = tokio::task::spawn_blocking(move || c.assert().failure().get_output().clone())
        .await
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    let png2 = shots.join("02.png");
    assert!(
        err.contains(&format!(
            "step 2 of 2 (tap \"Two\") failed: its screen cannot be compared with {}: the pictures are 2x1 and 1x1",
            png2.display()
        )),
        "{err}"
    );
    assert!(err.contains("\n1. tapped @e1 \"One\""), "{err}");
    assert!(
        shots.join("01.png").exists(),
        "step 1 kept its screen again"
    );
}

/// A 360 by 800 screenshot, white but for the dark blocks `(x, y, w, h)`.
fn blocks(dark: &[(usize, usize, usize, usize)]) -> phonedriver_core::device::Image {
    let mut luma = vec![255u8; 360 * 800];
    for &(x, y, w, h) in dark {
        for row in y..y + h {
            luma[row * 360 + x..row * 360 + x + w].fill(0);
        }
    }
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 360, 800);
    encoder.set_color(png::ColorType::Grayscale);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&luma)
        .unwrap();
    phonedriver_core::device::Image {
        width: 360,
        height: 800,
        format: phonedriver_core::device::ImageFormat::Png,
        bytes,
    }
}

/// An app with one button over an open keyboard.
fn keyboard_up() -> phonedriver_core::raw::RawTree {
    phonedriver_core::raw::RawTree::from_android_json(
        r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]},
        {"id":2,"type":"input_method","package":"com.google.android.inputmethod.latin","bounds":[0,500,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"One","b":[0,100,360,160],"f":"vVe","a":["tap"]},
        {"p":-1,"w":2,"cls":"android.widget.FrameLayout","b":[0,500,360,800],"f":"vVe"}]}"#,
        phonedriver_core::geometry::Scale { density: 1.0 },
    )
    .unwrap()
}

/// A replay of a screen on which only pixels with no text changed. It passes where this host reads text; where it
/// cannot, nothing says the text is unchanged, so the replay stops and says why (D89).
async fn only_pixels_changed(home: &tempfile::TempDir, socket: &PathBuf, replay: &[&str]) {
    let out = cli_with(home, socket, replay, &[]).await;
    let shown = output(&out);
    let screen = phonedriver_core::geometry::Size { w: 360.0, h: 800.0 };
    match phonedriver::ocr::recognize(&blocks(&[]).bytes, screen) {
        Ok(_) => assert!(
            out.status.success() && shown.contains("1 region changed, no text"),
            "{shown}"
        ),
        Err(why) => assert!(
            !out.status.success() && shown.contains(&format!("text not compared: {why}")),
            "{shown}"
        ),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn replay_with_screens_does_not_fail_on_the_blink_of_a_text_caret() {
    let word = (40, 296, 96, 20);
    let at_the_end = (140, 296, 2, 20);
    let letter = at_the_end;
    let after_the_letter = (146, 296, 2, 20);
    let caret = |(x, y, w, h): (usize, usize, usize, usize)| {
        (
            "caret",
            phonedriver_core::geometry::Rect {
                x: x as f32,
                y: y as f32,
                w: w as f32,
                h: h as f32,
            },
        )
    };
    let fake = Arc::new(
        phonedriver_core::testing::FakeDevice::new(vec![keyboard_up()])
            .lacking(phonedriver_core::device::Capabilities::FRAMES)
            .with_screenshot(blocks(&[word, at_the_end])),
    );
    fake.set_overlays(vec![caret(at_the_end)]);
    let (home, socket) = fake_daemon_on(fake.clone()).await;
    let steps = home.path().join("run.steps");
    let tap =
        json!({"method": "act", "params": {"action": {"kind": "tap", "target": {"text": "One"}}}});
    std::fs::write(&steps, format!("{tap}\n")).unwrap();
    let shots = home.path().join("shots");
    let (file, dir) = (steps.to_str().unwrap(), shots.to_str().unwrap());
    let replay = ["replay", file, "--screens", dir];
    let first = cli(&home, &socket, &replay).await;
    assert!(first.contains("kept 1 screen"), "{first}");

    // The caret is in the other half of its blink.
    fake.set_screenshot(blocks(&[word]));
    let off = cli(&home, &socket, &replay).await;
    assert!(
        off.contains("1 screen matched")
            && off.contains("screen compared without: keyboard, caret")
            && !off.contains("changed"),
        "{off}"
    );

    // A narrow letter stands where the kept screen's caret stood, and the caret after it.
    fake.set_overlays(vec![caret(after_the_letter)]);
    for drawn in [
        blocks(&[word, letter, after_the_letter]),
        blocks(&[word, letter]),
    ] {
        fake.set_screenshot(drawn);
        only_pixels_changed(&home, &socket, &replay).await;
    }

    // An empty focused field names no place for its caret: one thin upright bar in it is the caret, more is not.
    let field = |name| {
        let (x, y, w, h) = (24usize, 280usize, 300usize, 48usize);
        let mut area = caret((x, y, w, h));
        area.0 = name;
        area
    };
    std::fs::remove_file(shots.join("01.png")).unwrap();
    fake.set_overlays(vec![field("empty field")]);
    fake.set_screenshot(blocks(&[(40, 292, 2, 24)]));
    cli(&home, &socket, &replay).await;
    fake.set_screenshot(blocks(&[]));
    let blinked = cli(&home, &socket, &replay).await;
    assert!(
        blinked.contains("1 screen matched") && !blinked.contains("changed"),
        "{blinked}"
    );
    fake.set_screenshot(blocks(&[(40, 292, 2, 24), (60, 292, 40, 24)]));
    only_pixels_changed(&home, &socket, &replay).await;

    // A picture kept before carets were noted holds one nobody pointed out.
    std::fs::remove_file(shots.join("01.png")).unwrap();
    fake.set_overlays(Vec::new());
    fake.set_screenshot(blocks(&[word, at_the_end]));
    cli(&home, &socket, &replay).await;
    fake.set_overlays(vec![caret(at_the_end)]);
    fake.set_screenshot(blocks(&[word]));
    let older = cli(&home, &socket, &replay).await;
    assert!(
        older.contains("1 screen matched") && !older.contains("changed"),
        "{older}"
    );
}

async fn cli_with(
    home: &tempfile::TempDir,
    socket: &PathBuf,
    args: &[&str],
    env: &[(&str, &str)],
) -> std::process::Output {
    let mut c = Command::cargo_bin("phonedriver").unwrap();
    c.env("PHONEDRIVER_HOME", home.path())
        .env("PHONEDRIVER_SOCKET", socket)
        .env_remove("PHONEDRIVER_SESSION")
        .env_remove("PHONEDRIVER_DEVICE")
        .env_remove("PHONEDRIVER_SECRET")
        .envs(env.iter().copied())
        .args(args);
    tokio::task::spawn_blocking(move || c.output().unwrap())
        .await
        .unwrap()
}

fn everything_under(dir: &std::path::Path) -> String {
    let mut all = String::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            all += &everything_under(&path);
        } else if let Ok(text) = std::fs::read_to_string(&path) {
            all += &text;
        }
    }
    all
}

fn typing_trees(value: &str) -> Vec<phonedriver_core::raw::RawTree> {
    let mut trees = vec![fakes::field_tree("", false), fakes::field_tree("", false)];
    trees.extend(std::iter::repeat_n(fakes::field_tree(value, false), 20));
    trees
}

fn password_trees(secret: &str) -> Vec<phonedriver_core::raw::RawTree> {
    let mut trees = vec![fakes::field_tree("", true), fakes::field_tree("", true)];
    let dots = "•".repeat(secret.chars().count());
    trees.extend(std::iter::repeat_n(fakes::field_tree(&dots, true), 20));
    trees
}

fn output(out: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replayed_secret_goes_only_into_a_password_or_code_field_unless_the_environment_allows_any()
 {
    let (home, socket) = fake_daemon(typing_trees("hunter4-test")).await;
    let steps = home.path().join("login.steps");
    let step = json!({"method": "act", "params": {"action": {"kind": "type", "secret": true, "secret_env": "PHONEDRIVER_SECRET_1", "into": {"text": "Field"}}}});
    std::fs::write(&steps, format!("{step}\n")).unwrap();
    let file = steps.to_str().unwrap();
    let refused = cli_with(
        &home,
        &socket,
        &["replay", file],
        &[("PHONEDRIVER_SECRET_1", "hunter4-test")],
    )
    .await;
    let shown = output(&refused);
    assert!(!refused.status.success(), "{shown}");
    assert!(
        shown.contains("only into a password or one-time code field"),
        "{shown}"
    );
    assert!(
        shown.contains("PHONEDRIVER_REPLAY_SECRET_ANY_FIELD=1"),
        "{shown}"
    );
    assert!(!shown.contains("hunter4-test"), "{shown}");
    let allowed = cli_with(
        &home,
        &socket,
        &["replay", file],
        &[
            ("PHONEDRIVER_SECRET_1", "hunter4-test"),
            ("PHONEDRIVER_REPLAY_SECRET_ANY_FIELD", "1"),
        ],
    )
    .await;
    let shown = output(&allowed);
    assert!(allowed.status.success(), "{shown}");
    assert!(!shown.contains("hunter4-test"), "{shown}");
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn replay_screens_masks_the_text_it_read_from_a_screen_that_shows_the_secret() {
    use std::os::unix::fs::PermissionsExt;
    let (home, socket) = fake_daemon(password_trees("hunter2-test-secret")).await;
    let steps = home.path().join("login.steps");
    let step = json!({"method": "act", "params": {"action": {"kind": "type", "secret": true, "secret_env": "PHONEDRIVER_SECRET_1", "into": {"text": "Field"}}}});
    std::fs::write(&steps, format!("{step}\n")).unwrap();
    let shots = home.path().join("shots");
    std::fs::create_dir(&shots).unwrap();
    let mut black = Vec::new();
    let mut encoder = png::Encoder::new(&mut black, 1, 1);
    encoder.set_color(png::ColorType::Rgb);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&[0, 0, 0])
        .unwrap();
    std::fs::write(shots.join("01.png"), black).unwrap();
    let bin = home.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let count = home.path().join("ocr-count");
    let tesseract = bin.join("tesseract");
    std::fs::write(
        &tesseract,
        format!(
            "#!/bin/sh\ncat > /dev/null\nn=$(cat {c} 2>/dev/null || echo 0)\nn=$((n+1))\necho $n > {c}\n[ $n -ge 2 ] && printf '5\\t1\\t1\\t1\\t1\\t1\\t0\\t0\\t3\\t3\\t96\\thunter2-test-secret\\n'\nexit 0\n",
            c = count.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&tesseract, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))
    .unwrap();
    let out = cli_with(
        &home,
        &socket,
        &[
            "replay",
            steps.to_str().unwrap(),
            "--screens",
            shots.to_str().unwrap(),
        ],
        &[
            ("PHONEDRIVER_SECRET_1", "hunter2-test-secret"),
            ("PATH", path.to_str().unwrap()),
        ],
    )
    .await;
    let shown = output(&out);
    assert!(!out.status.success(), "{shown}");
    assert!(shown.contains("its screen is not the one in"), "{shown}");
    assert!(shown.contains("+ \"•••\""), "{shown}");
    assert!(!shown.contains("hunter2-test-secret"), "{shown}");
    let now = shots.join("01.now.png");
    assert_eq!(
        std::fs::read(&now).unwrap(),
        fakes::PNG,
        "the screen it showed is kept"
    );
    assert!(
        shown.contains(&format!(
            "hint: The screen it showed is in {}. If that one is right, put it in place of {}.",
            now.display(),
            shots.join("01.png").display()
        )),
        "{shown}"
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn save_stages_its_file_under_a_fresh_name_and_follows_no_link_beside_it() {
    let (home, socket) = fake_daemon(vec![fakes::tree(&["One"])]).await;
    let dir = home.path();
    let victim = dir.join("victim.txt");
    std::fs::write(&victim, "keep me").unwrap();
    std::os::unix::fs::symlink(&victim, dir.join("run.steps.tmp")).unwrap();
    std::fs::write(dir.join("other.steps.tmp"), "someone else's").unwrap();
    for file in ["run.steps", "other.steps"] {
        cli(&home, &socket, &["snapshot"]).await;
        cli(&home, &socket, &["tap", "One"]).await;
        let path = dir.join(file);
        let saved = cli(&home, &socket, &["save", path.to_str().unwrap()]).await;
        assert!(saved.starts_with("saved 1 step to "), "{saved}");
        let meta = std::fs::symlink_metadata(&path).unwrap();
        assert!(meta.file_type().is_file(), "{file} is not a plain file");
    }
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep me");
    assert_eq!(
        std::fs::read_to_string(dir.join("other.steps.tmp")).unwrap(),
        "someone else's"
    );
    assert!(
        std::fs::symlink_metadata(dir.join("run.steps.tmp"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn the_daemon_a_cli_starts_inherits_no_phonedriver_secret_variable() {
    let env = Env::new(DEVICES).await;
    env.cmd()
        .env("PHONEDRIVER_SECRET", "s-plain")
        .env("PHONEDRIVER_SECRET_1", "s-one")
        .env("PHONEDRIVER_SECRET_APP_PASSWORD", "s-named")
        .env("PHONEDRIVER_SECRETS_KEPT", "kept")
        .arg("devices")
        .assert()
        .success();
    let hello = env
        .rpc("hello", json!({"version": env!("CARGO_PKG_VERSION")}))
        .await;
    let pid = hello["result"]["pid"].as_u64().unwrap();
    let environ = std::fs::read(format!("/proc/{pid}/environ")).unwrap();
    let vars: Vec<String> = environ
        .split(|b| *b == 0)
        .map(|v| String::from_utf8_lossy(v).to_string())
        .collect();
    assert!(
        vars.iter().any(|v| v == "PHONEDRIVER_SECRETS_KEPT=kept"),
        "{vars:?}"
    );
    for v in &vars {
        assert!(
            !v.starts_with("PHONEDRIVER_SECRET=") && !v.starts_with("PHONEDRIVER_SECRET_"),
            "the daemon holds {v}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saved_secret_names_a_variable_and_a_replay_types_what_the_environment_holds() {
    let (home, socket) = fake_daemon(typing_trees("hunter2-test")).await;
    cli(&home, &socket, &["snapshot"]).await;
    let typed = cli_with(
        &home,
        &socket,
        &["type", "--secret", "--into", "Field"],
        &[("PHONEDRIVER_SECRET", "hunter2-test")],
    )
    .await;
    assert!(typed.status.success(), "{typed:?}");
    let steps = home.path().join("login.steps");
    let file = steps.to_str().unwrap();
    let saved = cli(&home, &socket, &["save", file]).await;
    assert!(
        saved.contains("1. type secret $PHONEDRIVER_SECRET_1 into \"Field\""),
        "{saved}"
    );
    assert!(
        saved.contains("set PHONEDRIVER_SECRET_1 before replaying"),
        "{saved}"
    );
    let kept = std::fs::read_to_string(&steps).unwrap();
    assert!(
        kept.contains(r#""secret_env":"PHONEDRIVER_SECRET_1""#),
        "{kept}"
    );
    assert!(!kept.contains("hunter2-test"), "{kept}");

    let (home, socket) = fake_daemon(password_trees("hunter3-test")).await;
    let replayed = cli_with(
        &home,
        &socket,
        &["replay", file],
        &[("PHONEDRIVER_SECRET_1", "hunter3-test")],
    )
    .await;
    let shown = format!(
        "{}{}",
        String::from_utf8_lossy(&replayed.stdout),
        String::from_utf8_lossy(&replayed.stderr)
    );
    assert!(replayed.status.success(), "{shown}");
    assert!(shown.starts_with("replayed 1 step in "), "{shown}");
    assert!(!shown.contains("hunter3-test"), "{shown}");
    let traces = everything_under(&home.path().join("traces"));
    assert!(traces.contains("\"secret_len\":12"), "{traces}");
    assert!(!traces.contains("hunter3-test"), "{traces}");
    assert!(!traces.contains("hunter2-test"), "{traces}");
    assert!(!std::fs::read_to_string(&steps).unwrap().contains("hunter3"));
    assert!(!everything_under(home.path()).contains("hunter3-test"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_secret_may_only_come_from_a_variable_that_begins_phonedriver_secret() {
    let (home, socket) = fake_daemon(typing_trees("x")).await;
    let steps = home.path().join("login.steps");
    let step = json!({"method": "act", "params": {"action": {"kind": "type", "secret": true, "secret_env": "HOME", "into": {"text": "Field"}}}});
    std::fs::write(&steps, format!("{step}\n")).unwrap();
    let out = cli_with(
        &home,
        &socket,
        &["replay", steps.to_str().unwrap()],
        &[("HOME", "/somewhere/private")],
    )
    .await;
    let err = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(!out.status.success(), "{err}");
    assert!(err.contains("must begin PHONEDRIVER_SECRET_"), "{err}");
    assert!(!err.contains("/somewhere/private"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn var_fills_double_brace_names_and_run_is_new_in_every_replay() {
    let (home, socket) = fake_daemon(vec![fakes::tree(&["One", "Two"])]).await;
    let steps = home.path().join("signup.steps");
    let tap = |text: &str| json!({"method": "act", "params": {"action": {"kind": "tap", "target": {"text": text}}}});
    std::fs::write(
        &steps,
        format!("{}\n{}\n", tap("{{which}}"), tap("test+{{run}}@{{domain}}")),
    )
    .unwrap();
    let file = steps.to_str().unwrap();
    let mut runs = Vec::new();
    for _ in 0..2 {
        let out = cli_with(
            &home,
            &socket,
            &[
                "replay",
                file,
                "--var",
                "domain=example.com",
                "--var",
                "which=Two",
            ],
            &[],
        )
        .await;
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(!out.status.success(), "{err}");
        assert!(
            err.contains("step 2 of 2 (tap \"test+") && err.contains("@example.com\") failed"),
            "{err}"
        );
        assert!(err.contains("\n1. tapped @e2 \"Two\""), "{err}");
        let run = err
            .split("test+")
            .nth(1)
            .unwrap()
            .split('@')
            .next()
            .unwrap();
        assert!(
            run.len() >= 6 && run.chars().all(|c| c.is_ascii_alphanumeric()),
            "{run}"
        );
        runs.push(run.to_string());
    }
    assert_ne!(runs[0], runs[1]);
    assert!(
        std::fs::read_to_string(&steps)
            .unwrap()
            .contains("{{run}}@{{domain}}")
    );

    let typed = home.path().join("typed.steps");
    let step = json!({"method": "act", "params": {"action": {"kind": "type", "text": "u-{{run}}", "into": {"text": "Field"}}}});
    std::fs::write(&typed, format!("{step}\n")).unwrap();
    // The field shows what was typed, `{{run}}` filled in: a replay stops at a type the field did not take.
    let fake = Arc::new(phonedriver_core::testing::FakeDevice::new(vec![
        fakes::field_tree("", false),
    ]));
    fake.on_text(|t| {
        use phonedriver_core::device::TextInput;
        match t {
            TextInput::Paste(v) | TextInput::SetValue(v) | TextInput::Keystrokes(v) => {
                Some(vec![fakes::field_tree(v, false)])
            }
            _ => None,
        }
    });
    let mut info = phonedriver_core::device::DeviceCore::info(fake.as_ref()).clone();
    info.capabilities |= phonedriver_core::device::Capabilities::SCREENSHOT;
    let (home, socket) = fake_daemon_on(Arc::new(fakes::Pixels(fake, info))).await;
    let out = cli(&home, &socket, &["replay", typed.to_str().unwrap()]).await;
    let first = out.lines().next().unwrap();
    assert!(
        first.starts_with("replayed 1 step in ")
            && first.ends_with(')')
            && first.contains(" (run "),
        "{out}"
    );
}
