use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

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

impl Watching {}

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
