use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{Capabilities, Device, LogReply};
use phonedriver_core::error::Error;
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::{Call, FakeDevice};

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
    /// The lines up to and including the first that holds `wanted`, and the ones that follow it within a moment.
    fn until(&self, wanted: &str) -> Vec<String> {
        let started = Instant::now();
        let mut seen = Vec::new();
        while started.elapsed() < Duration::from_secs(20) {
            if let Ok(line) = self.lines.recv_timeout(Duration::from_millis(100)) {
                let found = line.contains(wanted);
                seen.push(line);
                if found {
                    while let Ok(more) = self.lines.recv_timeout(Duration::from_millis(400)) {
                        seen.push(more);
                    }
                    return seen;
                }
            }
        }
        panic!("no line with {wanted:?} in 20 s: {seen:#?}");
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
