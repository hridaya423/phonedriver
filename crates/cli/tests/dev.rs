use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{Capabilities, Device, DeviceCore, LogReply};
use phonedriver_core::error::Error;
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct One(Arc<FakeDevice>);

#[async_trait]
impl DeviceSource for One {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(vec![Listed {
            id: "fake:1".into(),
            model: "Fake".into(),
            os: None,
            tier: "fake".into(),
            capabilities: self.0.info().capabilities,
        }])
    }
    async fn connect(&self, _id: &str) -> Result<Arc<dyn Device>, Error> {
        Ok(self.0.clone())
    }
}

fn page(title: &str, rows: &[&str]) -> RawTree {
    let mut nodes = vec![
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#
            .to_string(),
        format!(
            r#"{{"p":0,"w":1,"cls":"android.widget.TextView","text":"{title}","b":[0,40,360,90],"f":"vVeH"}}"#
        ),
    ];
    for (i, row) in rows.iter().enumerate() {
        let top = 100 + 100 * i as i32;
        nodes.push(format!(
            r#"{{"p":0,"w":1,"cls":"android.widget.Button","text":"{row}","b":[0,{top},360,{}],"f":"vVe","a":["tap"]}}"#,
            top + 60
        ));
    }
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[{}]}}"#,
        nodes.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

const TO_CHECKOUT: &str = concat!(
    r#"{"method":"act","params":{"action":{"kind":"tap","target":{"text":"Cart"}}},"summary":"tapped \"Cart\"","changed":true,"on":{"app":"com.example","over":false}}"#,
    "\n",
    r#"{"landmark":true,"method":"wait","params":{"condition":{"appears":{"role":"heading","text":"Checkout"}},"timeout_ms":400}}"#,
    "\n"
);

/// A shop whose first screen has a `Cart` button that opens the checkout screen, whose rows the test changes as a
/// developer changes the app between builds.
struct Shop {
    fake: Arc<FakeDevice>,
    first: Arc<Mutex<Vec<&'static str>>>,
    checkout: Arc<Mutex<Vec<&'static str>>>,
}

fn shop() -> Shop {
    let fake = Arc::new(FakeDevice::new(vec![page("Home", &[])]).lacking(Capabilities::FRAMES));
    fake.install(&[("com.example", "Shop")]);
    let first = Arc::new(Mutex::new(vec!["Cart"]));
    let checkout = Arc::new(Mutex::new(vec!["Pay now"]));
    let rows = first.clone();
    fake.on_launch(move |_| Some(vec![page("Shop", &rows.lock().unwrap())]));
    let rows = checkout.clone();
    fake.on_gesture(move |_| Some(vec![page("Checkout", &rows.lock().unwrap())]));
    Shop {
        fake,
        first,
        checkout,
    }
}

async fn served(fake: Arc<FakeDevice>) -> (tempfile::TempDir, PathBuf) {
    let home = tempfile::tempdir().unwrap();
    let daemon = Daemon::new(
        Arc::new(One(fake)),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    let socket = if cfg!(windows) {
        PathBuf::from(format!(
            r"\\.\pipe\phonedriver-test-{}-{}-dev",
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

/// A project folder with the app's path to checkout saved and a first build of it.
fn project() -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(folder.path().join("paths/com.example")).unwrap();
    std::fs::write(
        folder.path().join("paths/com.example/checkout.steps"),
        TO_CHECKOUT,
    )
    .unwrap();
    std::fs::write(folder.path().join("app.apk"), b"build 1").unwrap();
    folder
}

fn phonedriver(folder: &Path, home: &tempfile::TempDir, socket: &Path) -> std::process::Command {
    let mut c = std::process::Command::new(assert_cmd::cargo::cargo_bin("phonedriver"));
    c.current_dir(folder)
        .env("PHONEDRIVER_HOME", home.path())
        .env("PHONEDRIVER_SOCKET", socket)
        .env_remove("PHONEDRIVER_SESSION")
        .env_remove("PHONEDRIVER_DEVICE")
        .env_remove("PHONEDRIVER_SECRET");
    c
}

async fn once(folder: &Path, home: &tempfile::TempDir, socket: &Path) -> (Option<i32>, String) {
    let mut c = phonedriver(folder, home, socket);
    c.args(["dev", "app.apk", "--path", "checkout", "--once"]);
    let out = tokio::task::spawn_blocking(move || c.output().unwrap())
        .await
        .unwrap();
    let shown = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.code(), shown)
}

fn installs(fake: &FakeDevice) -> usize {
    fake.calls()
        .iter()
        .filter(|c| matches!(c, Call::Install(_)))
        .count()
}

/// The lines of a running `dev`, read as they come.
struct Watching {
    child: std::process::Child,
    lines: mpsc::Receiver<String>,
}

impl Watching {
    /// The lines up to and including the first that holds `wanted`, and the ones printed with it. It waits for that
    /// line or for `dev` to close its output, however long a round takes on a loaded machine; only five minutes with
    /// no line at all counts as a hang.
    fn until(&self, wanted: &str) -> Vec<String> {
        let mut seen = Vec::new();
        loop {
            match self.lines.recv_timeout(Duration::from_secs(300)) {
                Ok(line) => {
                    let found = line.contains(wanted);
                    seen.push(line);
                    if found {
                        while let Ok(more) = self.lines.recv_timeout(Duration::from_millis(400)) {
                            seen.push(more);
                        }
                        return seen;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    panic!("`dev` closed its output before a line with {wanted:?}: {seen:#?}")
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    panic!(
                        "`dev` printed nothing for 5 minutes and no line with {wanted:?}: {seen:#?}"
                    )
                }
            }
        }
    }
}

impl Drop for Watching {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn build(folder: &Path, pieces: &[&[u8]], apart: Duration) {
    let mut file = std::fs::File::create(folder.join("app.apk")).unwrap();
    for piece in pieces {
        file.write_all(piece).unwrap();
        file.flush().unwrap();
        std::thread::sleep(apart);
    }
}

/// Decision D235. A developer edits the checkout screen and builds; `dev` installs the build once it has stopped
/// changing, goes down the saved path back to checkout and prints what changed there. A crash on the way is named
/// with its first frame in the app's code, a step that finds nothing prints the screen it met, and `dev` keeps
/// watching after both.
#[tokio::test(flavor = "multi_thread")]
async fn dev_lands_back_on_the_edited_screen_after_each_build_and_says_what_changed() {
    let shop = shop();
    let (home, socket) = served(shop.fake.clone()).await;
    let folder = project();
    let at = folder.path().to_path_buf();
    let mut c = phonedriver(&at, &home, &socket);
    c.args(["dev", "app.apk", "--path", "checkout"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit());
    let mut child = c.spawn().unwrap();
    let out = std::io::BufReader::new(child.stdout.take().unwrap());
    let (tx, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in out.lines().map_while(Result::ok) {
            let _ = tx.send(line);
        }
    });
    let dev = Watching { child, lines };

    let first = tokio::task::block_in_place(|| dev.until("replayed checkout"));
    assert_eq!(
        first[0], "watching app.apk · path checkout (2 steps)",
        "{first:#?}"
    );
    let arrival = first
        .iter()
        .position(|l| l.contains("replayed checkout"))
        .unwrap();
    assert!(
        first[arrival].contains("installed (")
            && first[arrival].contains(" s) · replayed checkout ("),
        "{first:#?}"
    );
    assert!(
        first.get(arrival + 1).is_some_and(|l| l.starts_with("  ")),
        "the first arrival prints the screen's header: {first:#?}"
    );
    assert_eq!(installs(&shop.fake), 1);

    *shop.checkout.lock().unwrap() = vec!["Place order", "Free delivery over $30"];
    tokio::task::block_in_place(|| {
        build(
            &at,
            &[b"build 2 ", b"more ", b"and ", b"the end"],
            Duration::from_millis(120),
        )
    });
    let second = tokio::task::block_in_place(|| dev.until("replayed checkout"));
    let changes: Vec<&String> = second.iter().filter(|l| l.starts_with("  ")).collect();
    assert!(
        changes.iter().any(|l| l.contains("\"Place order\"")),
        "{second:#?}"
    );
    assert!(
        changes
            .iter()
            .any(|l| l.starts_with("  + ") && l.contains("\"Free delivery over $30\"")),
        "{second:#?}"
    );
    assert!(
        changes.iter().all(|l| !l.contains("@e")),
        "a ref of dev's own look means nothing to the reader: {second:#?}"
    );
    assert_eq!(
        installs(&shop.fake),
        2,
        "one install for one build written in four pieces: {second:#?}"
    );

    shop.fake.answer_logs(LogReply {
        text: String::new(),
        crash: Some(
            "java.lang.NullPointerException: no cart at com.example.Cart.onPay(Cart.kt:88)".into(),
        ),
        pid: None,
    });
    tokio::task::block_in_place(|| build(&at, &[b"build 3"], Duration::ZERO));
    let third = tokio::task::block_in_place(|| dev.until("crashed"));
    let line = third.iter().find(|l| l.contains("crashed")).unwrap();
    assert!(
        line.ends_with(
            "crashed at step 1: java.lang.NullPointerException: no cart at com.example.Cart.onPay(Cart.kt:88)"
        ),
        "{third:#?}"
    );

    shop.fake.answer_logs(LogReply {
        text: String::new(),
        crash: None,
        pid: None,
    });
    *shop.first.lock().unwrap() = vec!["Orders"];
    tokio::task::block_in_place(|| build(&at, &[b"build 4"], Duration::ZERO));
    let fourth = tokio::task::block_in_place(|| dev.until("step 1 of 2"));
    let line = fourth.iter().find(|l| l.contains("step 1 of 2")).unwrap();
    assert!(line.contains("(tap \"Cart\")"), "{fourth:#?}");
    assert!(
        fourth
            .iter()
            .any(|l| l.starts_with("  ") && l.contains("\"Orders\"")),
        "the screen the step met: {fourth:#?}"
    );

    *shop.first.lock().unwrap() = vec!["Cart"];
    tokio::task::block_in_place(|| build(&at, &[b"build 5"], Duration::ZERO));
    tokio::task::block_in_place(|| dev.until("replayed checkout"));
    assert_eq!(installs(&shop.fake), 5);
}

/// For a coding agent: `--once` does one install, path and difference after its own build, and its exit status
/// says whether the path arrived.
#[tokio::test(flavor = "multi_thread")]
async fn dev_once_does_one_round_and_exits_0_when_the_path_arrived_and_1_when_it_did_not() {
    let shop = shop();
    let (home, socket) = served(shop.fake.clone()).await;
    let folder = project();

    let (code, shown) = once(folder.path(), &home, &socket).await;
    assert_eq!(code, Some(0), "{shown}");
    assert!(!shown.contains("watching"), "{shown}");
    assert!(shown.contains("replayed checkout"), "{shown}");

    *shop.checkout.lock().unwrap() = vec!["Place order"];
    let (code, shown) = once(folder.path(), &home, &socket).await;
    assert_eq!(code, Some(0), "{shown}");
    assert!(shown.contains("\"Pay now\""), "{shown}");
    assert!(shown.contains("\"Place order\""), "{shown}");

    let (code, shown) = once(folder.path(), &home, &socket).await;
    assert_eq!(code, Some(0), "{shown}");
    assert!(shown.contains("no change on the screen"), "{shown}");

    shop.fake.answer_logs(LogReply {
        text: String::new(),
        crash: Some(
            "java.lang.IllegalStateException: boom at com.example.Cart.onPay(Cart.kt:12)".into(),
        ),
        pid: None,
    });
    let (code, shown) = once(folder.path(), &home, &socket).await;
    assert_eq!(code, Some(1), "{shown}");
    assert!(shown.contains("crashed at step 1: java.lang.IllegalStateException: boom at com.example.Cart.onPay(Cart.kt:12)"), "{shown}");
    assert_eq!(installs(&shop.fake), 4);
}

/// `--json` gives a round's facts as data, one object a line.
#[tokio::test(flavor = "multi_thread")]
async fn dev_json_gives_each_round_as_one_object() {
    let shop = shop();
    let (home, socket) = served(shop.fake.clone()).await;
    let folder = project();
    let run = |json: bool| {
        let mut c = phonedriver(folder.path(), &home, &socket);
        c.args(["dev", "app.apk", "--path", "checkout", "--once"]);
        if json {
            c.arg("--json");
        }
        c
    };
    let out = run(false).output().unwrap();
    assert!(out.status.success());
    *shop.checkout.lock().unwrap() = vec!["Place order"];
    let mut c = run(true);
    let out = tokio::task::spawn_blocking(move || c.output().unwrap())
        .await
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    let round: serde_json::Value = serde_json::from_str(text.trim()).unwrap();
    assert_eq!(round["arrived"], true, "{round}");
    assert_eq!(round["path"], "checkout", "{round}");
    assert!(round["installed_ms"].is_u64(), "{round}");
    assert!(round["path_ms"].is_u64(), "{round}");
    let changes = round["changes"].as_array().unwrap();
    assert!(
        changes
            .iter()
            .any(|c| c.as_str().unwrap().contains("\"Place order\"")),
        "{round}"
    );

    shop.fake.answer_logs(LogReply {
        text: String::new(),
        crash: Some(
            "java.lang.IllegalStateException: boom at com.example.Cart.onPay(Cart.kt:12)".into(),
        ),
        pid: None,
    });
    let mut c = run(true);
    let out = tokio::task::spawn_blocking(move || c.output().unwrap())
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let round: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&out.stdout).trim()).unwrap();
    assert_eq!(round["arrived"], false, "{round}");
    assert_eq!(round["crashed"]["step"], 1, "{round}");
    assert_eq!(
        round["crashed"]["what"],
        "java.lang.IllegalStateException: boom at com.example.Cart.onPay(Cart.kt:12)",
        "{round}"
    );
}

/// A build script that reads `src/version.txt` when it starts, marks itself running with `building`, waits while a
/// file `hold` exists, writes the file `WRITES` names when that is set, a file of a new name in `gen` when `FRESH`
/// is, then copies what it read to `app.apk`, or fails as `build_script` does when it read `broken`. With
/// `HIDE_GIT`, its first run ends by moving `.git` away, so the next listings fail until the test puts it back. The
/// marker and the hold let a test save during the build without timing it.
fn held_build_script(folder: &Path) -> PathBuf {
    std::fs::create_dir_all(folder.join("src")).unwrap();
    std::fs::create_dir_all(folder.join("gen")).unwrap();
    std::fs::write(folder.join("src/version.txt"), "1").unwrap();
    std::fs::write(
        folder.join(".gitignore"),
        "app.apk\nseen.txt\nbuilding\nhold\nhid\ngit-away\n",
    )
    .unwrap();
    let git = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(folder)
        .status()
        .unwrap();
    assert!(git.success());
    if cfg!(windows) {
        let script = folder.join("build.bat");
        std::fs::write(
            &script,
            "@echo off\r\ncopy /y src\\version.txt seen.txt >nul\r\necho.>building\r\n:wait\r\nif exist hold (ping -n 2 127.0.0.1 >nul & goto wait)\r\ndel building\r\nif defined WRITES >%WRITES% echo %RANDOM% %TIME%\r\nif defined FRESH >gen\\out-%RANDOM%%RANDOM%.txt echo x\r\nfindstr /c:broken seen.txt >nul && (echo compiling Cart.kt & echo error: Cart.kt:88: unresolved reference: total 1>&2 & exit /b 1)\r\ncopy /y seen.txt app.apk >nul\r\nif defined HIDE_GIT if not exist hid (echo.>hid & attrib -h .git & ren .git git-away)\r\n",
        )
        .unwrap();
        script
    } else {
        let script = folder.join("build.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\ncp src/version.txt seen.txt\n: > building\nwhile [ -e hold ]; do sleep 0.1; done\nrm -f building\nif [ -n \"$WRITES\" ]; then echo $$ > \"$WRITES\"; fi\nif [ -n \"$FRESH\" ]; then echo $$ > \"gen/out-$$.txt\"; fi\nif grep -q broken seen.txt; then echo compiling Cart.kt; echo 'error: Cart.kt:88: unresolved reference: total' >&2; exit 1; fi\ncp seen.txt app.apk\nif [ -n \"$HIDE_GIT\" ] && [ ! -e hid ]; then : > hid; mv .git git-away; fi\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            let mut perms = std::fs::metadata(&script).unwrap().permissions();
            std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
            std::fs::set_permissions(&script, perms).unwrap();
        }
        script
    }
}

/// `dev` with `script` as its build and `env` in its environment, its lines read as they come.
fn dev_building(
    at: &Path,
    home: &tempfile::TempDir,
    socket: &Path,
    script: &Path,
    env: &[(&str, &str)],
) -> Watching {
    let mut c = phonedriver(at, home, socket);
    c.args(["dev", "app.apk", "--path", "checkout", "--"])
        .arg(script)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit());
    c.envs(env.iter().copied());
    let mut child = c.spawn().unwrap();
    let out = std::io::BufReader::new(child.stdout.take().unwrap());
    let (tx, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in out.lines().map_while(Result::ok) {
            let _ = tx.send(line);
        }
    });
    Watching { child, lines }
}

/// Waits, for at most a minute, until `path` exists.
fn appears(path: &Path) {
    let started = Instant::now();
    while !path.exists() {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "no {} in 60 s",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// How many rounds the lines report, built or failed.
fn rounds(seen: &[String]) -> usize {
    seen.iter()
        .filter(|l| l.contains("replayed checkout") || l.contains("build failed"))
        .count()
}

impl Watching {
    /// Reads lines into `seen` until it reports `n` rounds, for at most a minute.
    fn rounds(&self, seen: &mut Vec<String>, n: usize) {
        let started = Instant::now();
        while rounds(seen) < n {
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "{n} rounds not reported in 60 s: {seen:#?}"
            );
            if let Ok(line) = self.lines.recv_timeout(Duration::from_millis(100)) {
                seen.push(line);
            }
        }
    }

    /// Reads lines into `seen` until one holds `wanted`, for at most a minute.
    fn line(&self, seen: &mut Vec<String>, wanted: &str) {
        let started = Instant::now();
        while !seen.iter().any(|l| l.contains(wanted)) {
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "no line with {wanted:?} in 60 s: {seen:#?}"
            );
            if let Ok(line) = self.lines.recv_timeout(Duration::from_millis(100)) {
                seen.push(line);
            }
        }
    }

    /// Reads lines into `seen` for `how_long`.
    fn quiet(&self, seen: &mut Vec<String>, how_long: Duration) {
        let started = Instant::now();
        while started.elapsed() < how_long {
            if let Ok(line) = self.lines.recv_timeout(Duration::from_millis(100)) {
                seen.push(line);
            }
        }
    }
}

/// Decision D311: a file saved while the build runs is built in one more round when this one ends, with no further
/// save. Before, the listing taken after the round already held the save, and nothing was built until the next.
#[tokio::test(flavor = "multi_thread")]
async fn dev_builds_again_a_file_saved_while_its_build_ran() {
    let shop = shop();
    let (home, socket) = served(shop.fake.clone()).await;
    let folder = project();
    let at = folder.path().to_path_buf();
    std::fs::remove_file(at.join("app.apk")).unwrap();
    let script = held_build_script(&at);
    std::fs::write(at.join("hold"), "").unwrap();
    let dev = dev_building(&at, &home, &socket, &script, &[]);
    tokio::task::block_in_place(|| appears(&at.join("building")));
    std::fs::write(at.join("src/version.txt"), "2").unwrap();
    std::fs::remove_file(at.join("hold")).unwrap();
    let mut seen = Vec::new();
    tokio::task::block_in_place(|| dev.rounds(&mut seen, 2));
    assert_eq!(installs(&shop.fake), 2, "{seen:#?}");
    assert_eq!(
        std::fs::read_to_string(at.join("app.apk")).unwrap().trim(),
        "2"
    );
}

/// Decision D311: a build that writes a listed file of a new name on every run is not learned, and would build for
/// ever with nobody saving. Three rounds in a row started by files that changed while a round ran, the next such
/// round is not started: a line names the files and `dev` waits for a save. A save starts rounds again, as many.
#[tokio::test(flavor = "multi_thread")]
async fn dev_with_a_build_that_writes_a_new_file_each_time_waits_after_three_rounds_in_a_row() {
    let shop = shop();
    let (home, socket) = served(shop.fake.clone()).await;
    let folder = project();
    let at = folder.path().to_path_buf();
    std::fs::remove_file(at.join("app.apk")).unwrap();
    let script = held_build_script(&at);
    let dev = dev_building(&at, &home, &socket, &script, &[("FRESH", "1")]);
    let waiting = "rounds keep starting from files changed while they ran (gen/out-";
    let mut seen = Vec::new();
    tokio::task::block_in_place(|| {
        dev.line(&mut seen, waiting);
        dev.quiet(&mut seen, Duration::from_secs(5));
    });
    assert_eq!(rounds(&seen), 4, "{seen:#?}");
    std::fs::write(at.join("src/version.txt"), "2").unwrap();
    tokio::task::block_in_place(|| {
        dev.rounds(&mut seen, 8);
        dev.quiet(&mut seen, Duration::from_secs(5));
    });
    assert_eq!(rounds(&seen), 8, "{seen:#?}");
    assert_eq!(seen.iter().filter(|l| l.contains(waiting)).count(), 2);
    assert_eq!(installs(&shop.fake), 8);
}

fn watching(folder: &Path, home: &tempfile::TempDir, socket: &Path, args: &[&str]) -> Watching {
    let mut c = phonedriver(folder, home, socket);
    c.args(["dev", "app.apk", "--path", "checkout"])
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit());
    let mut child = c.spawn().unwrap();
    let out = std::io::BufReader::new(child.stdout.take().unwrap());
    let (tx, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in out.lines().map_while(Result::ok) {
            let _ = tx.send(line);
        }
    });
    Watching { child, lines }
}

fn put(folder: &Path, name: &str, text: &str) {
    let file = folder.join(name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

fn flutter_project(folder: &Path) {
    put(
        folder,
        "pubspec.yaml",
        "name: shop\ndependencies:\n  flutter:\n    sdk: flutter\n",
    );
    put(folder, "lib/main.dart", "void main() {}");
}

fn launches(fake: &FakeDevice) -> usize {
    fake.calls()
        .iter()
        .filter(|c| matches!(c, Call::Launch(..)))
        .count()
}

async fn head(stream: &mut tokio::net::TcpStream) -> String {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let Ok(byte) = stream.read_u8().await else {
            break;
        };
        head.push(byte);
    }
    String::from_utf8_lossy(&head).into_owned()
}

async fn frame(stream: &mut tokio::net::TcpStream) -> Option<Value> {
    stream.read_u8().await.ok()?;
    let second = stream.read_u8().await.ok()?;
    let length = match second & 0x7F {
        126 => u64::from(stream.read_u16().await.ok()?),
        n => u64::from(n),
    };
    let mut mask = [0; 4];
    stream.read_exact(&mut mask).await.ok()?;
    let mut data = vec![0; length as usize];
    stream.read_exact(&mut data).await.ok()?;
    for (i, b) in data.iter_mut().enumerate() {
        *b ^= mask[i % 4];
    }
    serde_json::from_slice(&data).ok()
}

async fn say(stream: &mut tokio::net::TcpStream, message: Value) {
    let data = message.to_string().into_bytes();
    let mut out = vec![0x81];
    if data.len() < 126 {
        out.push(data.len() as u8);
    } else {
        out.push(126);
        out.extend((data.len() as u16).to_be_bytes());
    }
    out.extend(data);
    let _ = stream.write_all(&out).await;
}

/// A VM service with a `flutter run` attached, which registered `reloadSources` as `s1.reloadSources`; `reload` is
/// what the reload does to the app.
async fn vm_service(reload: impl Fn() + Send + Sync + 'static) -> (String, Arc<Mutex<Vec<Value>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!(
        "ws://127.0.0.1:{}/c0de=/ws",
        listener.local_addr().unwrap().port()
    );
    let calls = Arc::new(Mutex::new(Vec::new()));
    let (log, reload) = (calls.clone(), Arc::new(reload));
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let (log, reload) = (log.clone(), reload.clone());
            tokio::spawn(async move {
                if !head(&mut s).await.starts_with("GET /c0de=/ws ") {
                    return;
                }
                let _ = s
                    .write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n")
                    .await;
                while let Some(call) = frame(&mut s).await {
                    let result = match call["method"].as_str().unwrap_or_default() {
                        "streamListen" => {
                            say(&mut s, json!({"jsonrpc": "2.0", "method": "streamNotify", "params": {"streamId": "Service", "event": {"kind": "ServiceRegistered", "service": "reloadSources", "method": "s1.reloadSources", "alias": "Flutter Tools"}}})).await;
                            json!({"type": "Success"})
                        }
                        "getVM" => json!({"isolates": [{"id": "isolates/7", "name": "main"}]}),
                        "s1.reloadSources" => {
                            log.lock().unwrap().push(call["params"].clone());
                            reload();
                            json!({"type": "Success"})
                        }
                        _ => json!(null),
                    };
                    say(
                        &mut s,
                        json!({"jsonrpc": "2.0", "id": call["id"], "result": result}),
                    )
                    .await;
                }
            });
        }
    });
    (address, calls)
}

/// Decision D1136. With the VM service of a `flutter run`, a Dart change is hot reloaded in the running app: nothing
/// is installed or started again, and the screen is compared as after a build.
#[tokio::test(flavor = "multi_thread")]
async fn dev_hot_reloads_a_dart_change_through_flutter_run_s_vm_service() {
    let shop = shop();
    shop.fake.set_tree(page("Shop", &["Cart"]));
    let (home, socket) = served(shop.fake.clone()).await;
    let folder = project();
    flutter_project(folder.path());
    let fake = shop.fake.clone();
    let (vm, calls) = vm_service(move || fake.set_tree(page("Checkout", &["Place order"]))).await;
    let dev = watching(folder.path(), &home, &socket, &["--vm-service", &vm]);

    let first = tokio::task::block_in_place(|| dev.until("attached to `flutter run`"));
    assert_eq!(
        first[0],
        "watching this folder, hot reloading Flutter through the VM service · path checkout (2 steps)",
        "{first:#?}"
    );
    assert!(
        first.iter().any(|l| l.contains("replayed checkout")),
        "{first:#?}"
    );
    assert!(
        !first.iter().any(|l| l.contains("c0de")),
        "the auth code: {first:#?}"
    );

    put(
        folder.path(),
        "dev.log",
        "a file that is neither Dart nor part of the build",
    );
    put(folder.path(), "lib/main.dart", "void main() { print(1); }");
    let next = tokio::task::block_in_place(|| dev.until("hot reloaded ("));
    let said = next.join("\n");
    assert!(!said.contains("native files changed"), "{said}");
    assert!(
        said.contains("- button \"Pay now\"") && said.contains("+ button \"Place order\""),
        "{said}"
    );
    assert_eq!(calls.lock().unwrap().len(), 1);
    assert_eq!(calls.lock().unwrap()[0]["isolateId"], "isolates/7");

    put(
        folder.path(),
        "android/app/src/main/kotlin/Main.kt",
        "class Main",
    );
    let native = tokio::task::block_in_place(|| dev.until("native files changed"));
    assert!(
        native
            .iter()
            .any(|l| l == "native files changed (android/app/src/main/kotlin/Main.kt): restart `flutter run` to take them"),
        "{native:#?}"
    );
    assert_eq!((installs(&shop.fake), launches(&shop.fake)), (0, 0));
    assert_eq!(
        calls.lock().unwrap().len(),
        1,
        "a native change is not reloaded"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn dev_refuses_a_vm_service_off_this_machine_and_flutter_reload_without_one() {
    let shop = shop();
    let (home, socket) = served(shop.fake.clone()).await;
    let folder = project();
    for (args, said) in [
        (
            &["--hot-reload", "flutter"][..],
            "--hot-reload flutter needs --vm-service",
        ),
        (
            &["--vm-service", "http://192.168.1.20:8181/c0de=/"][..],
            "not a VM service on this machine",
        ),
    ] {
        let mut c = phonedriver(folder.path(), &home, &socket);
        c.args(["dev", "app.apk", "--path", "checkout", "--once"])
            .args(args);
        let out = tokio::task::spawn_blocking(move || c.output().unwrap())
            .await
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && err.contains(said), "{err}");
        assert!(!err.contains("c0de"), "{err}");
    }
    assert_eq!(installs(&shop.fake), 0);
}
