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

/// F18 of the first-time-user round of 2026-12-01: `dev nothing.apk --path checkout` printed `watching nothing.apk`
/// and waited for ever, and only `--once` said the file was not there.
#[tokio::test(flavor = "multi_thread")]
async fn dev_for_a_file_that_is_not_there_yet_says_so_in_its_first_line() {
    let shop = shop();
    let (home, socket) = served(shop.fake.clone()).await;
    let folder = project();
    let mut c = phonedriver(folder.path(), &home, &socket);
    c.args(["dev", "nothing.apk", "--path", "checkout"])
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
    let first = tokio::task::block_in_place(|| dev.until("watching"));
    assert_eq!(
        first[0], "watching nothing.apk, which does not exist yet · path checkout (2 steps)",
        "{first:#?}"
    );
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

/// The path is found by its name among the apps' paths, and a name two apps share must say which.
#[tokio::test(flavor = "multi_thread")]
async fn dev_names_the_apps_when_two_have_a_path_of_that_name() {
    let shop = shop();
    let (home, socket) = served(shop.fake.clone()).await;
    let folder = project();
    std::fs::create_dir_all(folder.path().join("paths/com.other")).unwrap();
    std::fs::write(
        folder.path().join("paths/com.other/checkout.steps"),
        TO_CHECKOUT,
    )
    .unwrap();
    let (code, shown) = once(folder.path(), &home, &socket).await;
    assert_eq!(code, Some(1), "{shown}");
    assert!(
        shown.contains("com.example/checkout") && shown.contains("com.other/checkout"),
        "{shown}"
    );
    assert_eq!(installs(&shop.fake), 0, "{shown}");
}

/// A path saved after `apps install` begins with that install. `dev` installs each build itself, so the path's own
/// install steps at its start are left out, and the steps keep their numbers in the file.
#[tokio::test(flavor = "multi_thread")]
async fn dev_leaves_out_the_install_a_path_was_saved_after() {
    let shop = shop();
    let (home, socket) = served(shop.fake.clone()).await;
    let folder = project();
    std::fs::write(
        folder.path().join("paths/com.example/checkout.steps"),
        format!(
            "{}\n{TO_CHECKOUT}",
            r#"{"method":"app","params":{"action":"install","app":null,"path":"C:\\old\\app.apk","permissions":[]}}"#
        ),
    )
    .unwrap();
    let (code, shown) = once(folder.path(), &home, &socket).await;
    assert_eq!(code, Some(0), "{shown}");
    assert_eq!(installs(&shop.fake), 1, "{shown}");

    *shop.first.lock().unwrap() = vec!["Orders"];
    let (code, shown) = once(folder.path(), &home, &socket).await;
    assert_eq!(code, Some(1), "{shown}");
    assert!(shown.contains("step 2 of 3 (tap \"Cart\")"), "{shown}");
}

/// A build script that copies `src/version.txt` to `app.apk`, and fails with an error line when the source says
/// `broken`.
fn build_script(folder: &Path) -> PathBuf {
    std::fs::create_dir_all(folder.join("src")).unwrap();
    std::fs::write(folder.join("src/version.txt"), "1").unwrap();
    std::fs::write(folder.join(".gitignore"), "app.apk\n").unwrap();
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
            "@echo off\r\nfindstr /c:broken src\\version.txt >nul && (echo compiling Cart.kt & echo error: Cart.kt:88: unresolved reference: total 1>&2 & exit /b 1)\r\ncopy /y src\\version.txt app.apk >nul\r\n",
        )
        .unwrap();
        script
    } else {
        let script = folder.join("build.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\nif grep -q broken src/version.txt; then echo compiling Cart.kt; echo 'error: Cart.kt:88: unresolved reference: total' >&2; exit 1; fi\ncp src/version.txt app.apk\n",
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

/// Decision D237. Given the build command after `--`, `dev` watches the folder it runs in, as git sees it, builds on
/// each change and goes on when the build works; a build that fails prints its last lines and installs nothing.
#[tokio::test(flavor = "multi_thread")]
async fn dev_with_a_build_command_builds_on_each_change_and_prints_a_failed_build() {
    let shop = shop();
    let (home, socket) = served(shop.fake.clone()).await;
    let folder = project();
    let at = folder.path().to_path_buf();
    std::fs::remove_file(at.join("app.apk")).unwrap();
    let script = build_script(&at);
    let dev = dev_building(&at, &home, &socket, &script, &[]);

    let first = tokio::task::block_in_place(|| dev.until("replayed checkout"));
    let line = first
        .iter()
        .find(|l| l.contains("replayed checkout"))
        .unwrap();
    assert!(line.contains(" built ("), "{first:#?}");
    assert_eq!(installs(&shop.fake), 1);

    *shop.checkout.lock().unwrap() = vec!["Place order"];
    std::fs::write(at.join("src/version.txt"), "2").unwrap();
    let second = tokio::task::block_in_place(|| dev.until("replayed checkout"));
    assert!(
        second.iter().any(|l| l.contains("\"Place order\"")),
        "{second:#?}"
    );
    assert_eq!(installs(&shop.fake), 2);

    std::fs::write(at.join("src/version.txt"), "broken").unwrap();
    let third = tokio::task::block_in_place(|| dev.until("build failed"));
    assert!(
        third
            .iter()
            .any(|l| l == "  error: Cart.kt:88: unresolved reference: total"),
        "{third:#?}"
    );
    assert_eq!(installs(&shop.fake), 2, "a failed build installs nothing");

    std::fs::write(at.join("src/version.txt"), "3").unwrap();
    tokio::task::block_in_place(|| dev.until("replayed checkout"));
    assert_eq!(installs(&shop.fake), 3);
}

/// A folder outside any git work tree is listed by walking it (D1115): a saved file starts a round as in a checkout.
#[tokio::test(flavor = "multi_thread")]
async fn dev_outside_git_watches_the_folder_it_walks() {
    let shop = shop();
    let (home, socket) = served(shop.fake.clone()).await;
    let folder = project();
    let at = folder.path().to_path_buf();
    std::fs::remove_file(at.join("app.apk")).unwrap();
    let script = build_script(&at);
    std::fs::remove_dir_all(at.join(".git")).unwrap();
    let above = at.parent().unwrap().to_string_lossy().to_string();
    let dev = dev_building(
        &at,
        &home,
        &socket,
        &script,
        &[("GIT_CEILING_DIRECTORIES", &above)],
    );
    tokio::task::block_in_place(|| dev.until("replayed checkout"));
    assert_eq!(installs(&shop.fake), 1);
    std::fs::write(at.join("src/version.txt"), "2").unwrap();
    tokio::task::block_in_place(|| dev.until("replayed checkout"));
    assert_eq!(installs(&shop.fake), 2);
    assert_eq!(
        std::fs::read_to_string(at.join("app.apk")).unwrap().trim(),
        "2"
    );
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

/// Decision D160 in the loop: a checkpoint of the app's data saved under the path's name is put back after each
/// install, so the path starts from that state (signed in, a cart filled) instead of making it again, and the line
/// says so.
#[tokio::test(flavor = "multi_thread")]
async fn dev_rewinds_to_the_checkpoint_named_as_the_path_and_says_so() {
    let shop = shop();
    shop.fake.set_app_data(b"signed in, 2 in the cart");
    let (home, socket) = served(shop.fake.clone()).await;
    let folder = project();
    let mut c = phonedriver(folder.path(), &home, &socket);
    c.args(["launch", "com.example"]);
    assert!(c.output().unwrap().status.success());
    let mut c = phonedriver(folder.path(), &home, &socket);
    c.args(["checkpoint", "checkout", "--app", "com.example"]);
    let out = c.output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    shop.fake.set_app_data(b"signed out");

    std::fs::write(
        folder.path().join("paths/com.example/checkout.steps"),
        format!(
            "{}\n{TO_CHECKOUT}",
            r#"{"method":"act","params":{"action":{"kind":"launch","app":"com.example","restart":true}},"summary":"restarted Shop"}"#
        ),
    )
    .unwrap();
    let (code, shown) = once(folder.path(), &home, &socket).await;
    assert_eq!(code, Some(0), "{shown}");
    assert!(
        shown.contains(" · rewound to \"checkout\" (") && shown.contains("replayed checkout"),
        "{shown}"
    );
    let calls = shop.fake.calls();
    let restored = calls
        .iter()
        .position(|c| matches!(c, Call::DataRestore(_)))
        .unwrap();
    let starts = calls[restored..]
        .iter()
        .filter(|c| matches!(c, Call::Launch(_) | Call::Relaunch(_)))
        .count();
    assert_eq!(
        starts, 1,
        "the rewind started the app; the path's own launch is not run again: {calls:?}"
    );
    assert_eq!(shop.fake.app_data(), b"signed in, 2 in the cart");
    let calls = shop.fake.calls();
    let installed = calls
        .iter()
        .position(|c| matches!(c, Call::Install(_)))
        .unwrap();
    let restored = calls
        .iter()
        .position(|c| matches!(c, Call::DataRestore(_)))
        .unwrap();
    assert!(installed < restored, "{calls:?}");
}

/// A watch starts with the screen's header even when an earlier round, of `--once` or of another watch, left a
/// screen to compare with: what changed since then is not what the person starting it asked to see.
#[tokio::test(flavor = "multi_thread")]
async fn dev_watching_starts_with_the_screens_header_after_an_earlier_round() {
    let shop = shop();
    let (home, socket) = served(shop.fake.clone()).await;
    let folder = project();
    let (code, shown) = once(folder.path(), &home, &socket).await;
    assert_eq!(code, Some(0), "{shown}");
    *shop.checkout.lock().unwrap() = vec!["Place order"];

    let mut c = phonedriver(folder.path(), &home, &socket);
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
    let at = first
        .iter()
        .position(|l| l.contains("replayed checkout"))
        .unwrap();
    assert_eq!(
        first.get(at + 1).map(String::as_str),
        Some("  app com.example (Shop)"),
        "{first:#?}"
    );
    assert_eq!(first.len(), at + 2, "{first:#?}");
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

/// Two saves during one round start exactly one more round.
#[tokio::test(flavor = "multi_thread")]
async fn dev_builds_two_saves_made_during_one_round_once_more() {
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
    std::fs::write(at.join("src/other.txt"), "a").unwrap();
    std::fs::write(at.join("src/version.txt"), "3").unwrap();
    std::fs::remove_file(at.join("hold")).unwrap();
    let mut seen = Vec::new();
    tokio::task::block_in_place(|| {
        dev.rounds(&mut seen, 2);
        dev.quiet(&mut seen, Duration::from_secs(5));
    });
    assert_eq!(rounds(&seen), 2, "{seen:#?}");
    assert_eq!(installs(&shop.fake), 2);
    assert_eq!(
        std::fs::read_to_string(at.join("app.apk")).unwrap().trim(),
        "3"
    );
}

/// A build that writes a file git lists, tracked (`add`) or not, does not build again and again: its second round
/// names the file, and the rounds stop at two. A person's save is still built once.
async fn a_build_that_writes_a_listed_file_stops(add: bool) {
    let shop = shop();
    let (home, socket) = served(shop.fake.clone()).await;
    let folder = project();
    let at = folder.path().to_path_buf();
    std::fs::remove_file(at.join("app.apk")).unwrap();
    let script = held_build_script(&at);
    let stamp = if cfg!(windows) {
        "gen\\stamp.txt"
    } else {
        "gen/stamp.txt"
    };
    if add {
        std::fs::write(at.join("gen/stamp.txt"), "0").unwrap();
        let git = std::process::Command::new("git")
            .args(["add", "gen/stamp.txt"])
            .current_dir(&at)
            .status()
            .unwrap();
        assert!(git.success());
    }
    let dev = dev_building(&at, &home, &socket, &script, &[("WRITES", stamp)]);
    let mut seen = Vec::new();
    tokio::task::block_in_place(|| {
        dev.line(&mut seen, "build writes gen/stamp.txt: not watched");
        dev.quiet(&mut seen, Duration::from_secs(5));
    });
    assert_eq!(rounds(&seen), 2, "{seen:#?}");
    std::fs::write(at.join("src/version.txt"), "2").unwrap();
    tokio::task::block_in_place(|| {
        dev.rounds(&mut seen, 3);
        dev.quiet(&mut seen, Duration::from_secs(5));
    });
    assert_eq!(rounds(&seen), 3, "{seen:#?}");
    assert_eq!(installs(&shop.fake), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn dev_with_a_build_that_writes_a_tracked_file_stops_after_one_more_round() {
    a_build_that_writes_a_listed_file_stops(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn dev_with_a_build_that_writes_an_untracked_file_stops_after_one_more_round() {
    a_build_that_writes_a_listed_file_stops(false).await;
}

/// The artifact is what the build is for, so a build that writes it into the folder `dev` watches is not a person's
/// save: one round at the start, not two.
#[tokio::test(flavor = "multi_thread")]
async fn dev_with_a_build_that_writes_the_artifact_into_the_watched_folder_builds_once() {
    let shop = shop();
    let (home, socket) = served(shop.fake.clone()).await;
    let folder = project();
    let at = folder.path().to_path_buf();
    std::fs::remove_file(at.join("app.apk")).unwrap();
    let script = held_build_script(&at);
    std::fs::write(
        at.join(".gitignore"),
        "seen.txt\nbuilding\nhold\nhid\ngit-away\n",
    )
    .unwrap();
    let dev = dev_building(&at, &home, &socket, &script, &[]);
    let mut seen = Vec::new();
    tokio::task::block_in_place(|| {
        dev.rounds(&mut seen, 1);
        dev.quiet(&mut seen, Duration::from_secs(5));
    });
    assert_eq!(rounds(&seen), 1, "{seen:#?}");
    assert_eq!(installs(&shop.fake), 1);
    std::fs::write(at.join("src/version.txt"), "2").unwrap();
    tokio::task::block_in_place(|| {
        dev.rounds(&mut seen, 2);
        dev.quiet(&mut seen, Duration::from_secs(5));
    });
    assert_eq!(rounds(&seen), 2, "{seen:#?}");
    assert_eq!(installs(&shop.fake), 2);
}

/// A save made while a build fails starts the next round too.
#[tokio::test(flavor = "multi_thread")]
async fn dev_builds_a_file_saved_while_a_failing_build_ran() {
    let shop = shop();
    let (home, socket) = served(shop.fake.clone()).await;
    let folder = project();
    let at = folder.path().to_path_buf();
    std::fs::remove_file(at.join("app.apk")).unwrap();
    let script = held_build_script(&at);
    let dev = dev_building(&at, &home, &socket, &script, &[]);
    let mut seen = Vec::new();
    tokio::task::block_in_place(|| dev.rounds(&mut seen, 1));
    std::fs::write(at.join("hold"), "").unwrap();
    std::fs::write(at.join("src/version.txt"), "broken").unwrap();
    tokio::task::block_in_place(|| appears(&at.join("building")));
    std::fs::write(at.join("src/version.txt"), "3").unwrap();
    std::fs::remove_file(at.join("hold")).unwrap();
    tokio::task::block_in_place(|| dev.rounds(&mut seen, 3));
    assert!(seen.iter().any(|l| l.contains("build failed")), "{seen:#?}");
    let last = seen
        .iter()
        .rev()
        .find(|l| l.contains("replayed checkout") || l.contains("build failed"));
    assert!(last.unwrap().contains("replayed checkout"), "{seen:#?}");
    assert_eq!(installs(&shop.fake), 2, "{seen:#?}");
    assert_eq!(
        std::fs::read_to_string(at.join("app.apk")).unwrap().trim(),
        "3"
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

/// The same for a file written after the build's process exits, by something it left running, while the round
/// installs and replays: here the test writes it at each install.
#[tokio::test(flavor = "multi_thread")]
async fn dev_with_a_file_written_after_each_build_ends_waits_after_three_rounds_in_a_row() {
    let shop = shop();
    let (home, socket) = served(shop.fake.clone()).await;
    let folder = project();
    let at = folder.path().to_path_buf();
    std::fs::remove_file(at.join("app.apk")).unwrap();
    let script = held_build_script(&at);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let writer = {
        let (fake, stop, later) = (shop.fake.clone(), stop.clone(), at.join("gen/later.txt"));
        std::thread::spawn(move || {
            let mut done = 0;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                let now = installs(&fake);
                if now > done {
                    done = now;
                    std::fs::write(&later, now.to_string()).unwrap();
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        })
    };
    let dev = dev_building(&at, &home, &socket, &script, &[]);
    let mut seen = Vec::new();
    tokio::task::block_in_place(|| {
        dev.line(
            &mut seen,
            "rounds keep starting from files changed while they ran (gen/later.txt)",
        );
        dev.quiet(&mut seen, Duration::from_secs(5));
    });
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    writer.join().unwrap();
    assert_eq!(rounds(&seen), 4, "{seen:#?}");
    assert_eq!(installs(&shop.fake), 4);
}

/// A listing that fails (here `.git` is moved away when the first build ends) is not read as every file gone: the
/// last good listing stands, and nothing starts a round until a file changes.
#[tokio::test(flavor = "multi_thread")]
async fn dev_takes_a_listing_that_fails_as_no_change() {
    let shop = shop();
    let (home, socket) = served(shop.fake.clone()).await;
    let folder = project();
    let at = folder.path().to_path_buf();
    std::fs::remove_file(at.join("app.apk")).unwrap();
    let script = held_build_script(&at);
    let above = at.parent().unwrap().to_string_lossy().to_string();
    let dev = dev_building(
        &at,
        &home,
        &socket,
        &script,
        &[("HIDE_GIT", "1"), ("GIT_CEILING_DIRECTORIES", &above)],
    );
    let mut seen = Vec::new();
    tokio::task::block_in_place(|| dev.rounds(&mut seen, 1));
    assert!(at.join("git-away").exists());
    std::fs::rename(at.join("git-away"), at.join(".git")).unwrap();
    tokio::task::block_in_place(|| dev.quiet(&mut seen, Duration::from_secs(5)));
    assert_eq!(rounds(&seen), 1, "{seen:#?}");
    std::fs::write(at.join("src/version.txt"), "2").unwrap();
    tokio::task::block_in_place(|| {
        dev.rounds(&mut seen, 2);
        dev.quiet(&mut seen, Duration::from_secs(3));
    });
    assert_eq!(rounds(&seen), 2, "{seen:#?}");
    assert_eq!(
        std::fs::read_to_string(at.join("app.apk")).unwrap().trim(),
        "2"
    );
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

/// A Metro that lists `com.example` and counts the reloads it is asked for.
async fn metro() -> (u16, Arc<Mutex<usize>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let reloads = Arc::new(Mutex::new(0));
    let counted = reloads.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let counted = counted.clone();
            tokio::spawn(async move {
                let asked = head(&mut s).await;
                let body = if asked.starts_with("GET /json/list ") {
                    r#"[{"appId":"com.example","webSocketDebuggerUrl":"ws://127.0.0.1:1/inspector"}]"#
                } else if asked.starts_with("GET /reload ") {
                    *counted.lock().unwrap() += 1;
                    "OK"
                } else {
                    ""
                };
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(reply.as_bytes()).await;
                let _ = s.shutdown().await;
            });
        }
    });
    (port, reloads)
}

async fn closed_port() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap().port()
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
async fn dev_builds_a_native_change_and_reloads_a_dart_one_with_a_build_command() {
    let shop = shop();
    shop.fake.set_tree(page("Shop", &["Cart"]));
    let (home, socket) = served(shop.fake.clone()).await;
    let folder = project();
    let at = folder.path().to_path_buf();
    std::fs::remove_file(at.join("app.apk")).unwrap();
    let script = build_script(&at);
    flutter_project(&at);
    let fake = shop.fake.clone();
    let (vm, calls) = vm_service(move || fake.set_tree(page("Checkout", &["Place order"]))).await;
    let dev = watching(
        &at,
        &home,
        &socket,
        &["--vm-service", &vm, "--", script.to_str().unwrap()],
    );
    tokio::task::block_in_place(|| dev.until("attached to `flutter run`"));
    assert_eq!(installs(&shop.fake), 0);

    put(&at, "lib/main.dart", "void main() { print(2); }");
    tokio::task::block_in_place(|| dev.until("hot reloaded ("));
    assert_eq!(installs(&shop.fake), 0);

    put(&at, "android/app/build.gradle.kts", "plugins {}");
    let built = tokio::task::block_in_place(|| dev.until("built ("));
    assert!(
        built.iter().any(|l| {
            l == "native files changed (android/app/build.gradle.kts): building (restart `flutter run` if hot reload stops)"
        }),
        "{built:#?}"
    );
    assert_eq!(installs(&shop.fake), 1);
    assert_eq!(calls.lock().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn dev_builds_instead_when_no_flutter_run_answers() {
    let shop = shop();
    let (home, socket) = served(shop.fake.clone()).await;
    let folder = project();
    let at = folder.path().to_path_buf();
    std::fs::remove_file(at.join("app.apk")).unwrap();
    let script = build_script(&at);
    flutter_project(&at);
    let vm = format!("http://127.0.0.1:{}/s3cretC0de=/", closed_port().await);
    let dev = watching(
        &at,
        &home,
        &socket,
        &["--vm-service", &vm, "--", script.to_str().unwrap()],
    );
    let first = tokio::task::block_in_place(|| dev.until("replayed checkout"));
    assert!(
        first.iter().any(|l| l
            .starts_with("hot reload unavailable (nothing answers at the VM service")
            && l.ends_with("): building")),
        "{first:#?}"
    );
    assert_eq!(installs(&shop.fake), 1);

    put(&at, "lib/main.dart", "void main() { print(3); }");
    let next = tokio::task::block_in_place(|| dev.until("replayed checkout"));
    assert!(
        next.iter()
            .any(|l| l.starts_with("hot reload unavailable (")),
        "{next:#?}"
    );
    assert!(next.iter().any(|l| l.contains("built (")), "{next:#?}");
    assert_eq!(installs(&shop.fake), 2);
    assert!(
        !first.iter().chain(&next).any(|l| l.contains("s3cretC0de")),
        "the auth code: {first:#?} {next:#?}"
    );
}

/// Decision D1136. A React Native dev build takes its JavaScript from Metro: a change to it is reloaded through
/// Metro and the path gone down again with nothing built or installed; a change to native code waits for a build.
#[tokio::test(flavor = "multi_thread")]
async fn dev_reloads_a_react_native_change_through_metro_and_installs_a_native_one() {
    let shop = shop();
    let (home, socket) = served(shop.fake.clone()).await;
    let folder = project();
    put(
        folder.path(),
        "package.json",
        r#"{"dependencies":{"react-native":"0.88.1"}}"#,
    );
    put(folder.path(), "App.tsx", "export default () => null");
    let (port, reloads) = metro().await;
    let port = port.to_string();
    let dev = watching(folder.path(), &home, &socket, &["--metro-port", &port]);
    let first = tokio::task::block_in_place(|| dev.until("replayed checkout"));
    assert_eq!(
        first[0],
        format!(
            "watching this folder and app.apk, reloading React Native through Metro at 127.0.0.1:{port} · path checkout (2 steps)"
        ),
        "{first:#?}"
    );
    assert_eq!(installs(&shop.fake), 1);

    *shop.checkout.lock().unwrap() = vec!["Place order"];
    put(
        folder.path(),
        "App.tsx",
        "export default () => 'Place order'",
    );
    let next = tokio::task::block_in_place(|| dev.until("reloaded through Metro ("));
    let said = next.join("\n");
    assert!(
        said.contains("replayed checkout") && said.contains("+ button \"Place order\""),
        "{said}"
    );
    assert_eq!((installs(&shop.fake), *reloads.lock().unwrap()), (1, 1));

    put(
        folder.path(),
        "android/app/build.gradle",
        "apply plugin: 'x'",
    );
    let native = tokio::task::block_in_place(|| dev.until("native files changed"));
    assert!(
        native.iter().any(|l| l
            == "native files changed (android/app/build.gradle): build the app; dev installs app.apk when it changes"),
        "{native:#?}"
    );
    build(folder.path(), &[b"build 2"], Duration::ZERO);
    tokio::task::block_in_place(|| dev.until("installed ("));
    assert_eq!((installs(&shop.fake), *reloads.lock().unwrap()), (2, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn dev_once_asked_to_reload_without_metro_says_why_and_installs() {
    let shop = shop();
    let (home, socket) = served(shop.fake.clone()).await;
    let folder = project();
    let port = closed_port().await.to_string();
    let mut c = phonedriver(folder.path(), &home, &socket);
    c.args([
        "dev",
        "app.apk",
        "--path",
        "checkout",
        "--once",
        "--hot-reload",
        "rn",
        "--metro-port",
        &port,
    ]);
    let out = tokio::task::spawn_blocking(move || c.output().unwrap())
        .await
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{said}");
    assert!(
        said.contains(&format!(
            "hot reload unavailable (no Metro answers at 127.0.0.1:{port})"
        )),
        "{said}"
    );
    assert_eq!(installs(&shop.fake), 1);

    let (port, reloads) = metro().await;
    let port = port.to_string();
    let mut c = phonedriver(folder.path(), &home, &socket);
    c.args([
        "dev",
        "app.apk",
        "--path",
        "checkout",
        "--once",
        "--hot-reload",
        "rn",
        "--metro-port",
        &port,
        "--json",
    ]);
    let out = tokio::task::spawn_blocking(move || c.output().unwrap())
        .await
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    let round: Value = serde_json::from_str(said.trim()).unwrap_or_else(|e| panic!("{e}: {said}"));
    assert_eq!(round["reloaded"]["by"], "metro", "{round}");
    assert_eq!(round["arrived"], true, "{round}");
    assert!(round["installed_ms"].is_null(), "{round}");
    assert_eq!((installs(&shop.fake), *reloads.lock().unwrap()), (1, 1));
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

/// `flutter run --vmservice-out-file=.dart_tool/phonedriver.vm` is found without `--vm-service` (decision D1180).
#[tokio::test(flavor = "multi_thread")]
async fn dev_finds_the_vm_service_file_flutter_run_writes_in_a_flutter_project() {
    let shop = shop();
    shop.fake.set_tree(page("Shop", &["Cart"]));
    let (home, socket) = served(shop.fake.clone()).await;
    let folder = project();
    flutter_project(folder.path());
    let fake = shop.fake.clone();
    let (vm, calls) = vm_service(move || fake.set_tree(page("Checkout", &["Place order"]))).await;
    put(folder.path(), ".dart_tool/phonedriver.vm", &vm);
    let dev = watching(folder.path(), &home, &socket, &[]);
    let first = tokio::task::block_in_place(|| dev.until("attached to `flutter run`"));
    assert_eq!(
        first[0],
        "watching this folder, hot reloading Flutter through the VM service · path checkout (2 steps)",
        "{first:#?}"
    );
    put(folder.path(), "lib/main.dart", "void main() { print(1); }");
    tokio::task::block_in_place(|| dev.until("hot reloaded ("));
    assert_eq!(calls.lock().unwrap().len(), 1);
}

/// While nothing is saved `dev` runs no git and lists nothing: it waits for the operating system to say a file
/// changed, and a save then still starts a round (decision D1180).
#[tokio::test(flavor = "multi_thread")]
async fn dev_lists_the_folder_only_after_the_system_says_a_file_changed() {
    let shop = shop();
    let (home, socket) = served(shop.fake.clone()).await;
    let folder = project();
    let at = folder.path().to_path_buf();
    let script = build_script(&at);
    let traced = tempfile::tempdir().unwrap();
    let trace = traced.path().join("git.log");
    let dev = dev_building(
        &at,
        &home,
        &socket,
        &script,
        &[("GIT_TRACE", trace.to_str().unwrap())],
    );
    let mut seen = Vec::new();
    tokio::task::block_in_place(|| {
        dev.rounds(&mut seen, 1);
        dev.quiet(&mut seen, Duration::from_secs(2));
    });
    let listed = || {
        std::fs::read_to_string(&trace)
            .unwrap_or_default()
            .matches("ls-files")
            .count()
    };
    let before = listed();
    assert!(before > 0, "git is traced");
    tokio::task::block_in_place(|| dev.quiet(&mut seen, Duration::from_secs(3)));
    assert!(
        listed() <= before + 1,
        "{} listings while idle",
        listed() - before
    );
    let rounds_before = rounds(&seen);
    put(&at, "src/version.txt", "2");
    tokio::task::block_in_place(|| dev.rounds(&mut seen, rounds_before + 1));
}
