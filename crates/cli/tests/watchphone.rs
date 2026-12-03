use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use phonedriver::daemon::trace::TraceOptions;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::Device;
use phonedriver_core::error::Error;
use phonedriver_core::geometry::Scale;
use phonedriver_core::notice::{Notice, Notices};
use phonedriver_core::raw::RawTree;
use phonedriver_core::scope::AppScope;
use phonedriver_core::testing::FakeDevice;
use serde_json::{Value, json};

use crate::fakes::tree;

const PHONE: &str = "fake:1";
const IPHONE: &str = "ios:00008110-ABC";
const HOOK_LOG: &str = "WATCHPHONE_HOOK_LOG";
const HOOK_EXIT: &str = "WATCHPHONE_HOOK_EXIT";

/// The program the watch tests run on each firing, which writes down what it was given. Without the variable that
/// names its file it does nothing.
#[test]
fn hook() {
    let Some(log) = std::env::var_os(HOOK_LOG) else {
        return;
    };
    let given: serde_json::Map<String, Value> = std::env::vars()
        .filter(|(name, _)| name.starts_with("PHONEDRIVER_"))
        .map(|(name, value)| (name, value.into()))
        .collect();
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .unwrap();
    writeln!(file, "{}", Value::Object(given)).unwrap();
    if let Some(code) = std::env::var(HOOK_EXIT).ok().and_then(|c| c.parse().ok()) {
        std::process::exit(code);
    }
}

struct Phones(Vec<(&'static str, Arc<FakeDevice>)>, Arc<AtomicUsize>);

#[async_trait]
impl DeviceSource for Phones {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(self
            .0
            .iter()
            .map(|(id, d)| Listed {
                id: (*id).into(),
                model: "Fake".into(),
                os: None,
                tier: "fake".into(),
                capabilities: d.info().capabilities,
            })
            .collect())
    }

    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
        self.1.fetch_add(1, Ordering::SeqCst);
        self.0
            .iter()
            .find(|(own, _)| *own == id)
            .map(|(_, d)| d.clone() as Arc<dyn Device>)
            .ok_or_else(|| Error::DeviceGone { id: id.into() })
    }
}

struct Rig {
    d: Arc<Daemon>,
    home: tempfile::TempDir,
    socket: PathBuf,
    fake: Arc<FakeDevice>,
    connects: Arc<AtomicUsize>,
}

async fn rig(fake: FakeDevice) -> Rig {
    scoped(fake, None).await
}

async fn scoped(fake: FakeDevice, scope: Option<&str>) -> Rig {
    let fake = Arc::new(fake);
    fake.install(&[("com.chat", "Chat"), ("com.maps", "Maps")]);
    let home = tempfile::tempdir().unwrap();
    let connects = Arc::new(AtomicUsize::new(0));
    let iphone = Arc::new(FakeDevice::new(vec![tree(&["Home"])]).with_id(IPHONE));
    let d = Daemon::start(
        Arc::new(Phones(
            vec![(PHONE, fake.clone()), (IPHONE, iphone)],
            connects.clone(),
        )),
        Config {
            home: home.path().to_path_buf(),
        },
        TraceOptions::default(),
        Vec::new(),
        Default::default(),
        scope.map(|s| AppScope::parse(s).unwrap().unwrap()),
    );
    let socket = if cfg!(windows) {
        PathBuf::from(format!(
            r"\\.\pipe\phonedriver-test-{}-{}-watchphone",
            std::process::id(),
            home.path().file_name().unwrap().to_string_lossy()
        ))
    } else {
        home.path().join("run").join("d.sock")
    };
    let listener = phonedriver::daemon::socket::listen(&socket).await.unwrap();
    tokio::spawn(d.clone().serve_on(listener));
    Rig {
        d,
        home,
        socket,
        fake,
        connects,
    }
}

/// A running `watch-phone`, and the lines it has printed.
struct Watching {
    child: Child,
    printed: Arc<Mutex<Vec<String>>>,
    log: PathBuf,
}

impl Drop for Watching {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

async fn until<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    let began = Instant::now();
    loop {
        if let Some(found) = ready() {
            return found;
        }
        assert!(began.elapsed() < Duration::from_secs(30), "no {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Long enough for several looks.
async fn a_few_looks() {
    tokio::time::sleep(Duration::from_millis(2000)).await;
}

impl Rig {
    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(assert_cmd::cargo::cargo_bin("phonedriver"));
        c.env("PHONEDRIVER_HOME", self.home.path())
            .env("PHONEDRIVER_SOCKET", &self.socket)
            .env_remove("PHONEDRIVER_SESSION")
            .env("PHONEDRIVER_DEVICE", PHONE)
            .env_remove("CI")
            .current_dir(self.home.path())
            .args(args);
        c
    }

    async fn cli(&self, args: &[&str]) -> (Option<i32>, String, String) {
        let mut c = self.command(args);
        let out = tokio::task::spawn_blocking(move || c.output().unwrap())
            .await
            .unwrap();
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    /// Starts watching with `flags`, the test binary's `hook` as the program, and returns once it says it watches.
    async fn watch(&self, flags: &[&str], env: &[(&str, &str)]) -> Watching {
        let log = self.home.path().join("hook.jsonl");
        let me = std::env::current_exe().unwrap();
        let mut args = vec!["watch-phone"];
        args.extend(flags);
        args.extend(["--run", me.to_str().unwrap(), "--"]);
        args.extend(["--exact", "watchphone::hook", "--test-threads", "1", "-q"]);
        let mut c = self.command(&args);
        c.env(HOOK_LOG, &log)
            .envs(env.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = c.spawn().unwrap();
        let printed = Arc::new(Mutex::new(Vec::new()));
        for pipe in [
            Box::new(child.stdout.take().unwrap()) as Box<dyn std::io::Read + Send>,
            Box::new(child.stderr.take().unwrap()),
        ] {
            let into = printed.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                    into.lock().unwrap().push(line);
                }
            });
        }
        let watching = Watching {
            child,
            printed,
            log,
        };
        watching.line("watching ").await;
        watching
    }
}

impl Watching {
    fn lines(&self) -> Vec<String> {
        self.printed.lock().unwrap().clone()
    }

    async fn line(&self, holding: &str) -> String {
        let found = until(holding, || {
            self.lines().into_iter().find(|l| l.contains(holding))
        });
        found.await
    }

    fn said(&self, holding: &str) -> usize {
        self.lines().iter().filter(|l| l.contains(holding)).count()
    }

    fn runs(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }

    async fn ran(&self, times: usize) -> Vec<Value> {
        until("run of the program", || {
            Some(self.runs()).filter(|r| r.len() >= times)
        })
        .await
    }
}

fn notice(package: &str, title: &str, text: &str, posted_ms: u64) -> Notice {
    Notice {
        key: format!("0|{package}|1|{title}|1"),
        package: package.into(),
        title: Some(title.into()),
        text: Some(text.into()),
        posted_ms,
        ongoing: false,
    }
}

fn up(notices: Vec<Notice>) -> Notices {
    Notices {
        now_ms: 5_000_000,
        notices,
    }
}

/// A screen whose front window is `package`'s. The fake says nothing of the app in front when it is asked for that
/// alone, as an API 37 emulator did for a second after a launch and for most of a stay on its home screen.
fn showing(package: &str) -> RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"{package}","bounds":[0,0,360,800]}}],"nodes":[{{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},{{"p":0,"w":1,"cls":"android.widget.Button","text":"Here","b":[0,100,360,160],"f":"vVe","a":["tap"]}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

const WORDS: &str = r#"code $(touch pwned) `id`; & | > < "q" 'r' %PATH% !x! \n"#;

#[tokio::test(flavor = "multi_thread")]
async fn a_new_notification_runs_the_program_once_with_its_words_in_variables_and_never_in_a_shell()
{
    let fake = FakeDevice::new(vec![tree(&["Home"])]);
    let old = notice("com.chat", "Old", "code old", 1);
    let new = notice("com.chat", "Ada", WORDS, 4_999_000);
    let mut lists = vec![up(vec![old.clone()]); 3];
    lists.push(up(vec![
        new,
        notice("com.maps", "Turn", "code left", 4_999_500),
        old,
    ]));
    fake.answer_notifications(lists);
    let rig = rig(fake).await;
    let watching = rig
        .watch(
            &["--on", "notification:code", "--app", "Chat"],
            &[
                ("PHONEDRIVER_SECRET", "hunter22"),
                ("PHONEDRIVER_SECRET_1", "hunter23"),
            ],
        )
        .await;
    let first = watching.line("watching ").await;
    assert!(
        first.starts_with("watching fake:1 for a notification from Chat with \"code\""),
        "{first}"
    );
    assert!(first.contains("1 up now, which does not fire"), "{first}");
    let runs = watching.ran(1).await;
    a_few_looks().await;
    assert_eq!(watching.runs().len(), 1, "{:?}", watching.lines());
    let given = &runs[0];
    assert_eq!(given["PHONEDRIVER_WATCH_KIND"], "notification");
    assert_eq!(given["PHONEDRIVER_WATCH_APP"], "com.chat");
    assert_eq!(given["PHONEDRIVER_WATCH_APP_NAME"], "Chat");
    assert_eq!(given["PHONEDRIVER_WATCH_TITLE"], "Ada");
    assert_eq!(given["PHONEDRIVER_WATCH_TEXT"], WORDS);
    assert_eq!(given["PHONEDRIVER_WATCH_TIME_MS"], "4999000");
    assert_eq!(given["PHONEDRIVER_DEVICE"], PHONE);
    assert!(given.get("PHONEDRIVER_SECRET").is_none(), "{given}");
    assert!(given.get("PHONEDRIVER_SECRET_1").is_none(), "{given}");
    assert!(!rig.home.path().join("pwned").exists());
    let fired = watching.line("fired 1").await;
    assert!(
        fired.starts_with("fired 1 · Chat · \"Ada\" \"code $(touch pwned)"),
        "{fired}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_text_fires_once_for_each_time_it_appears() {
    let rig = rig(FakeDevice::new(vec![tree(&["Home", "Order ready"])])).await;
    let watching = rig.watch(&["--on", "text:Order ready"], &[]).await;
    let first = watching.line("watching ").await;
    assert!(first.contains("on screen now"), "{first}");
    a_few_looks().await;
    assert_eq!(watching.runs().len(), 0);
    for time in 1..=2 {
        rig.fake.set_tree(tree(&["Home"]));
        a_few_looks().await;
        rig.fake.set_tree(tree(&["Home", "Order ready for Ada"]));
        let runs = watching.ran(time).await;
        a_few_looks().await;
        assert_eq!(watching.runs().len(), time, "{:?}", watching.lines());
        let given = &runs[time - 1];
        assert_eq!(given["PHONEDRIVER_WATCH_KIND"], "text");
        assert_eq!(given["PHONEDRIVER_WATCH_TEXT"], "Order ready for Ada");
        assert_eq!(given["PHONEDRIVER_WATCH_APP"], "com.example");
        assert_eq!(given["PHONEDRIVER_WATCH_TITLE"], "");
    }
    watching
        .line("fired 2 · \"Order ready for Ada\" is on screen")
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_fires_when_it_comes_to_the_front() {
    let rig = rig(FakeDevice::new(vec![showing("com.launcher")])).await;
    let watching = rig.watch(&["--on", "app:maps"], &[]).await;
    assert!(
        watching
            .line("watching ")
            .await
            .contains("for Maps to come to the front")
    );
    rig.fake.set_tree(showing("com.maps"));
    let runs = watching.ran(1).await;
    a_few_looks().await;
    assert_eq!(watching.runs().len(), 1);
    assert_eq!(runs[0]["PHONEDRIVER_WATCH_KIND"], "app");
    assert_eq!(runs[0]["PHONEDRIVER_WATCH_APP"], "com.maps");
    assert_eq!(runs[0]["PHONEDRIVER_WATCH_APP_NAME"], "Maps");
    assert_eq!(runs[0]["PHONEDRIVER_WATCH_TEXT"], "");
    rig.fake.set_tree(showing("com.launcher"));
    a_few_looks().await;
    rig.fake.set_tree(showing("com.maps"));
    watching.ran(2).await;
    watching.line("fired 2 · Maps came to the front").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn under_an_app_scope_an_app_fires_each_time_it_comes_from_one_outside_the_scope() {
    let rig = scoped(
        FakeDevice::new(vec![showing("com.launcher")]),
        Some("com.maps"),
    )
    .await;
    let watching = rig.watch(&["--on", "app:Maps"], &[]).await;
    a_few_looks().await;
    rig.fake.set_tree(showing("com.maps"));
    watching.ran(1).await;
    rig.fake.set_tree(showing("com.launcher"));
    a_few_looks().await;
    rig.fake.set_tree(showing("com.maps"));
    watching.ran(2).await;
    a_few_looks().await;
    assert_eq!(watching.runs().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_watch_holds_no_lease_writes_no_trace_line_and_touches_nothing() {
    let rig = rig(FakeDevice::new(vec![tree(&["Home"])])).await;
    let watching = rig.watch(&["--on", "text:Never"], &[]).await;
    a_few_looks().await;
    rig.d
        .call("agent", "snapshot", json!({"device": PHONE}))
        .await
        .unwrap();
    rig.d
        .call("agent", "release", json!({"device": PHONE}))
        .await
        .unwrap();
    let traces: String = std::fs::read_dir(rig.home.path().join("traces"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .collect();
    assert!(traces.contains("snapshot"), "{traces}");
    assert!(!traces.contains("sense"), "{traces}");
    assert!(rig.fake.calls().is_empty(), "{:?}", rig.fake.calls());
    assert_eq!(watching.runs().len(), 0);
    drop(watching);
    let look = async |look: Value| {
        rig.d
            .call("w", "sense", json!({"device": PHONE, "look": look}))
            .await
            .unwrap()
    };
    look(json!({"app": "Chat"})).await;
    let connected = rig.connects.load(Ordering::SeqCst);
    look(json!({"app": "Chat"})).await;
    assert_eq!(rig.connects.load(Ordering::SeqCst), connected);
    look(json!("done")).await;
    look(json!({"app": "Chat"})).await;
    assert_eq!(
        rig.connects.load(Ordering::SeqCst),
        connected + 1,
        "the end of a watch drops the connection no session holds"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_look_that_fails_is_traced_with_the_length_of_the_words_it_looked_for() {
    let rig = rig(FakeDevice::new(vec![tree(&["Home"])])).await;
    let look = json!({"notification": {"pattern": "swordfish", "app": "Nope"}});
    rig.d
        .call("w", "sense", json!({"device": PHONE, "look": look}))
        .await
        .unwrap_err();
    let traces: String = std::fs::read_dir(rig.home.path().join("traces"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .collect();
    assert!(traces.contains("sense"), "{traces}");
    assert!(traces.contains(r#""pattern":{"text_len":9}"#), "{traces}");
    assert!(!traces.contains("swordfish"), "{traces}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_secret_shown_in_a_notification_reaches_no_line_and_no_variable() {
    let fake = FakeDevice::new(vec![tree(&["Home"])]);
    let secret = "Sh0xK9pQ2vL7";
    fake.answer_notifications(vec![
        up(vec![]),
        up(vec![]),
        up(vec![]),
        up(vec![notice(
            "com.chat",
            "Bank",
            &format!("your key is {secret}"),
            7,
        )]),
    ]);
    let rig = rig(fake).await;
    rig.d
        .call(
            "agent",
            "act",
            json!({"device": PHONE, "action": {"kind": "type", "text": secret, "secret": true}}),
        )
        .await
        .ok();
    let watching = rig.watch(&["--on", "notification"], &[]).await;
    let runs = watching.ran(1).await;
    let given = runs[0].to_string();
    assert!(
        runs[0]["PHONEDRIVER_WATCH_TEXT"]
            .as_str()
            .unwrap()
            .starts_with("your key is ")
    );
    assert!(!given.contains(secret), "{given}");
    let said = watching.lines().join("\n");
    assert!(!said.contains(secret), "{said}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_that_fails_is_said_and_the_watch_goes_on() {
    let rig = rig(FakeDevice::new(vec![showing("com.launcher")])).await;
    let watching = rig.watch(&["--on", "app:Maps"], &[(HOOK_EXIT, "3")]).await;
    rig.fake.set_tree(showing("com.maps"));
    watching.line("firing 1: ").await;
    assert!(watching.line("firing 1: ").await.ends_with("exited 3"));
    rig.fake.set_tree(showing("com.launcher"));
    a_few_looks().await;
    rig.fake.set_tree(showing("com.maps"));
    watching.line("firing 2: ").await;
    assert_eq!(watching.said("fired "), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn json_prints_one_object_a_line() {
    let rig = rig(FakeDevice::new(vec![showing("com.launcher")])).await;
    let watching = {
        let log = rig.home.path().join("hook.jsonl");
        let me = std::env::current_exe().unwrap();
        let mut c = rig.command(&["watch-phone", "--json", "--on", "app:Maps", "--run"]);
        c.arg(me)
            .args([
                "--",
                "--exact",
                "watchphone::hook",
                "--test-threads",
                "1",
                "-q",
            ])
            .env(HOOK_LOG, &log)
            .stdout(Stdio::piped());
        let mut child = c.spawn().unwrap();
        let printed = Arc::new(Mutex::new(Vec::new()));
        let into = printed.clone();
        let pipe = child.stdout.take().unwrap();
        std::thread::spawn(move || {
            for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                into.lock().unwrap().push(line);
            }
        });
        Watching {
            child,
            printed,
            log,
        }
    };
    watching.line("\"watching\"").await;
    rig.fake.set_tree(showing("com.maps"));
    watching.line("\"fired\"").await;
    watching.ran(1).await;
    a_few_looks().await;
    for line in watching.lines() {
        let v: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("not JSON: {line}"));
        assert!(v["event"].is_string(), "{line}");
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_look_that_queued_behind_another_call_adds_no_line_after_the_last() {
    let rig = rig(FakeDevice::new(vec![tree(&["Home"])])).await;
    let mut watching = rig.watch(&["--on", "text:Never"], &[]).await;
    a_few_looks().await;
    rig.d
        .call(
            "agent",
            "wait",
            json!({"device": PHONE, "condition": {"appears": {"text": "Zzz"}}, "timeout_ms": 2600}),
        )
        .await
        .unwrap_err();
    rig.d
        .call("agent", "release", json!({"device": PHONE}))
        .await
        .unwrap();
    a_few_looks().await;
    let status = Command::new("kill")
        .args(["-INT", &watching.child.id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(watching.child.wait().unwrap().code(), Some(0));
    a_few_looks().await;
    let last = watching.lines().pop().unwrap();
    assert!(
        last.starts_with("ok stopped watching"),
        "{:?}",
        watching.lines()
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn ctrl_c_ends_it_with_how_often_it_fired_and_drops_the_connection() {
    let rig = rig(FakeDevice::new(vec![showing("com.launcher")])).await;
    for signal in ["-INT", "-TERM"] {
        rig.fake.set_tree(showing("com.launcher"));
        let mut watching = rig.watch(&["--on", "app:Maps"], &[]).await;
        rig.fake.set_tree(showing("com.maps"));
        watching.ran(1).await;
        let status = Command::new("kill")
            .args([signal, &watching.child.id().to_string()])
            .status()
            .unwrap();
        assert!(status.success());
        let last = watching.line("ok stopped watching").await;
        assert!(last.contains("1 firing"), "{last}");
        assert_eq!(watching.child.wait().unwrap().code(), Some(0));
        let before = rig.connects.load(Ordering::SeqCst);
        rig.d
            .call(
                "w",
                "sense",
                json!({"device": PHONE, "look": {"app": "Chat"}}),
            )
            .await
            .unwrap();
        assert_eq!(
            rig.connects.load(Ordering::SeqCst),
            before + 1,
            "the watch's connection was dropped when it ended"
        );
        rig.d
            .call("w", "sense", json!({"device": PHONE, "look": "done"}))
            .await
            .unwrap();
        std::fs::remove_file(&watching.log).unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_cannot_be_watched_is_refused_with_the_reason_and_nothing_runs() {
    let rig = rig(FakeDevice::new(vec![tree(&["Home"])])).await;
    let me = std::env::current_exe().unwrap();
    let me = me.to_str().unwrap();
    let refused = async |args: &[&str]| {
        let (code, out, err) = rig.cli(args).await;
        assert_ne!(code, Some(0), "{args:?}: {out}");
        assert!(out.is_empty(), "{args:?}: {out}");
        err
    };
    let e = refused(&["watch-phone", "--on", "battery", "--run", me]).await;
    assert!(
        e.contains("`notification`") && e.contains("`text:<words>`"),
        "{e}"
    );
    let e = refused(&["watch-phone", "--on", "text:", "--run", me]).await;
    assert!(e.contains("`text:<words>`"), "{e}");
    let e = refused(&[
        "watch-phone",
        "--on",
        "text:Done",
        "--app",
        "Chat",
        "--run",
        me,
    ])
    .await;
    assert!(e.contains("`--app` goes with `--on notification`"), "{e}");
    let e = refused(&["watch-phone", "--on", "app:Nothing", "--run", me]).await;
    assert!(e.contains("Nothing"), "{e}");
    let e = refused(&[
        "watch-phone",
        "--on",
        "notification",
        "--run",
        "no-such-program-here",
    ])
    .await;
    assert!(
        e.contains("no program") && e.contains("no-such-program-here"),
        "{e}"
    );
    let e = refused(&[
        "watch-phone",
        "--on",
        "notification",
        "--run",
        me,
        "--device",
        IPHONE,
    ])
    .await;
    assert!(e.contains("not yet on an iPhone"), "{e}");
    let e = refused(&[
        "watch-phone",
        "--on",
        "notification",
        "--run",
        me,
        "--device",
        "lab/x",
    ])
    .await;
    assert!(e.contains("run it on `lab` itself"), "{e}");
    let e = refused(&[
        "watch-phone",
        "--on",
        "notification",
        "--run",
        me,
        "--display",
        "hidden",
    ])
    .await;
    assert!(e.contains("the phone's own screen"), "{e}");
    let file = rig.home.path().join("hook.ps1");
    std::fs::write(&file, "x").unwrap();
    let e = refused(&[
        "watch-phone",
        "--on",
        "notification",
        "--run",
        file.to_str().unwrap(),
    ])
    .await;
    if cfg!(windows) {
        assert!(e.contains(".exe"), "{e}");
    } else {
        assert!(e.contains("chmod +x"), "{e}");
    }
    let e = refused(&["watch-phone", "--on", "notification", "--run", me]).await;
    assert!(e.contains("notifications"), "a fake with none says so: {e}");
}
