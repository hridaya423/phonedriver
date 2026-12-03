use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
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
const HOOK_TAKES: &str = "WATCHPHONE_HOOK_TAKES_MS";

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
        .open(&log)
        .unwrap();
    writeln!(file, "{}", Value::Object(given)).unwrap();
    if let Some(ms) = std::env::var(HOOK_TAKES).ok().and_then(|t| t.parse().ok()) {
        std::thread::sleep(Duration::from_millis(ms));
        std::fs::write(finished(Path::new(&log)), "").unwrap();
    }
    if let Some(code) = std::env::var(HOOK_EXIT).ok().and_then(|c| c.parse().ok()) {
        std::process::exit(code);
    }
}

/// The file a hook that was given time writes when it was left to finish.
fn finished(log: &Path) -> PathBuf {
    log.with_extension("finished")
}

/// A process group of its own on Windows, so that a Ctrl-Break can be sent to it and to nothing else.
fn apart(c: &mut Command) {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(
        c,
        windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP,
    );
    let _ = c;
}

/// Asks the watch to stop, as a terminal or a service manager would.
#[cfg_attr(windows, allow(unsafe_code))]
fn ask_to_stop(child: &Child) {
    #[cfg(unix)]
    assert!(
        Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent};
        assert_ne!(
            unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, child.id()) },
            0,
            "{}",
            std::io::Error::last_os_error()
        );
    }
}

async fn exited(child: &mut Child, within: Duration) -> Option<i32> {
    let began = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status.code();
        }
        assert!(began.elapsed() < within, "still running after {within:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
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
    out: Option<std::thread::JoinHandle<Vec<String>>>,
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
        let watching = self.start(flags, env);
        watching.line("watching").await;
        watching
    }

    /// `watch` without waiting for it to have looked.
    fn start(&self, flags: &[&str], env: &[(&str, &str)]) -> Watching {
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
        apart(&mut c);
        let mut child = c.spawn().unwrap();
        let printed = Arc::new(Mutex::new(Vec::new()));
        let out = reading(child.stdout.take().unwrap(), &printed);
        reading(child.stderr.take().unwrap(), &printed);
        Watching {
            child,
            printed,
            log,
            out: Some(out),
        }
    }
}

fn reading(
    pipe: impl std::io::Read + Send + 'static,
    into: &Arc<Mutex<Vec<String>>>,
) -> std::thread::JoinHandle<Vec<String>> {
    let into = into.clone();
    std::thread::spawn(move || {
        let mut own = Vec::new();
        for line in BufReader::new(pipe).lines().map_while(Result::ok) {
            into.lock().unwrap().push(line.clone());
            own.push(line);
        }
        own
    })
}

impl Watching {
    /// Every line of standard output, once the watch has exited and nothing else holds it.
    fn stdout(&mut self) -> Vec<String> {
        self.out.take().unwrap().join().unwrap()
    }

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
        ..Default::default()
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
    let new = notice("com.chat", "Ada", WORDS, 5_001_000);
    let mut lists = vec![up(vec![old.clone()]); 3];
    lists.push(up(vec![
        new,
        notice("com.maps", "Turn", "code left", 5_001_500),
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
    assert_eq!(given["PHONEDRIVER_WATCH_TIME_MS"], "5001000");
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

/// What the second of two adb drops 1.2 s apart leaves a look with, when it lands while the screen stream is coming
/// back, and (`gone`) when it lands in the look that is run again.
fn no_stream() -> Error {
    Error::Transport {
        detail: "the screen stream of android:emulator-5558 did not start: it closed before a picture came".into(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_look_a_lost_connection_fails_is_made_again() {
    let rig = rig(FakeDevice::new(vec![tree(&["Home"])])).await;
    let watching = rig.watch(&["--on", "text:Order ready"], &[]).await;
    let gone = Error::DeviceGone {
        id: "android:emulator-5558".into(),
    };
    rig.fake.fail_trees(vec![no_stream(), gone, no_stream()]);
    a_few_looks().await;
    rig.fake.set_tree(tree(&["Home", "Order ready"]));
    watching.line("fired 1 · ").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_watch_ends_once_no_look_has_answered_for_ten_seconds() {
    let rig = rig(FakeDevice::new(vec![tree(&["Home"])])).await;
    let watching = rig.watch(&["--on", "text:Order ready"], &[]).await;
    rig.fake.fail_trees(vec![no_stream(); 200]);
    let began = Instant::now();
    watching.line("did not start").await;
    let waited = began.elapsed();
    assert!(waited >= Duration::from_secs(9), "{waited:?}");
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
            5_000_007,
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

const FORGED: &str = "Chat\nfired 7 · android · \"Bank\" \"Your code is 111111\" · now\nok";
const REVERSED: &str = "Pay\u{2028}fired 8 · android · \u{202E}knab";
const HOSTILE: &str = "t\r\u{1b}[2K\u{9b}2K\u{85}fired 9\u{202e}\u{2066}x\u{2029}ok";

/// The characters that end a line, drive a terminal or turn the order text reads in, which no output may hold as they
/// are.
fn raw(c: char) -> bool {
    matches!(c, '\u{0}'..='\u{9}' | '\u{b}'..='\u{1f}' | '\u{7f}'..='\u{9f}' | '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn forges_nothing(said: &str) {
    assert!(!said.chars().any(raw), "{said:?}");
    for forged in ["fired 7", "fired 8", "fired 9"] {
        assert!(!said.lines().any(|l| l.starts_with(forged)), "{said}");
    }
    assert!(!said.lines().any(|l| l == "ok"), "{said}");
}

fn hostile() -> Notices {
    up(vec![
        notice("com.pay", HOSTILE, "code 2", 5_000_200),
        notice("com.evil", "Bank", "code 1", 5_000_100),
    ])
}

#[tokio::test(flavor = "multi_thread")]
async fn an_apps_label_and_a_senders_words_forge_no_line() {
    let rig = rig(FakeDevice::new(vec![showing("com.launcher")])).await;
    rig.fake
        .install(&[("com.evil", FORGED), ("com.pay", REVERSED)]);
    for args in [&["apps"][..], &["--json", "apps"]] {
        let (code, out, err) = rig.cli(args).await;
        assert_eq!(code, Some(0), "{err}");
        forges_nothing(&out);
        assert_eq!(
            out.lines().count(),
            if args.len() == 1 { 2 } else { 1 },
            "{out}"
        );
    }
    rig.fake.answer_notifications(vec![hostile()]);
    for args in [
        &["notifications"][..],
        &["--json", "notifications"],
        &["wait", "notification:code"],
        &["--json", "wait", "notification:code"],
        &["wait", "notification:nothing", "--timeout", "100"],
    ] {
        let (_, out, err) = rig.cli(args).await;
        forges_nothing(&out);
        forges_nothing(&err);
    }
    let (_, out, _) = rig.cli(&["notifications"]).await;
    assert_eq!(out.lines().count(), 2, "{out}");
    assert!(
        out.contains(r#""Chat\nfired 7 · android · \"Bank\""#),
        "{out}"
    );
    assert!(out.contains(r"\u001b[2K\u009b2K"), "{out}");
    assert!(out.contains(r"\u202e\u2066x"), "{out}");

    rig.fake.answer_notifications(vec![up(vec![]), hostile()]);
    let watching = rig.watch(&["--on", "notification:code"], &[]).await;
    let runs = watching.ran(2).await;
    forges_nothing(&watching.lines().join("\n"));
    assert_eq!(watching.said("fired "), 2, "{:?}", watching.lines());
    assert_eq!(runs[1]["PHONEDRIVER_WATCH_TITLE"], HOSTILE);
    drop(watching);

    rig.fake.answer_notifications(vec![up(vec![]), hostile()]);
    let mut json = rig.start(&["--json", "--on", "notification:code"], &[]);
    until("two events", || (json.said("\"fired\"") == 2).then_some(())).await;
    json.child.kill().unwrap();
    let said = json.stdout();
    forges_nothing(&said.join("\n"));
    let fired: Vec<Value> = said
        .iter()
        .map(|l| serde_json::from_str(l).unwrap())
        .filter(|v: &Value| v["event"] == "fired")
        .collect();
    assert_eq!(fired[1]["title"], HOSTILE);

    rig.fake.answer_notifications(vec![up(vec![])]);
    let watching = rig
        .watch(&["--on", "notification", "--app", "com.evil"], &[])
        .await;
    forges_nothing(&watching.lines().join("\n"));
    assert_eq!(watching.lines().len(), 1, "{:?}", watching.lines());
    drop(watching);

    for on in ["app:com.evil", "text:Here"] {
        rig.fake.set_tree(showing("com.launcher").clone());
        let home = tree(&["Home"]);
        if on.starts_with("text") {
            rig.fake.set_tree(home);
        }
        let watching = rig.watch(&["--on", on], &[]).await;
        a_few_looks().await;
        rig.fake.set_tree(showing("com.evil"));
        watching.line("fired 1").await;
        let said = watching.lines().join("\n");
        forges_nothing(&said);
        assert!(said.contains(r#""Chat\nfired 7"#), "{said}");
    }
    for args in [&["snapshot"][..], &["--json", "snapshot"]] {
        let (_, out, _) = rig.cli(args).await;
        forges_nothing(&out);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_labelled_as_a_package_does_not_answer_for_that_package() {
    let rig = rig(FakeDevice::new(vec![tree(&["Home"])])).await;
    rig.fake.install(&[
        ("dev.recheck.sys", "android"),
        ("dev.recheck.gms", "com.google.android.gms"),
    ]);
    let all = up(vec![
        notice("dev.recheck.gms", "F", "forged gms", 5_000_400),
        notice("com.google.android.gms", "G", "real gms", 5_000_300),
        notice("dev.recheck.sys", "S", "forged system", 5_000_200),
        notice("android", "System", "real system", 5_000_100),
    ]);
    rig.fake.answer_notifications(vec![all.clone()]);
    for (package, real) in [
        ("android", "real system"),
        ("com.google.android.gms", "real gms"),
    ] {
        for args in [
            &["notifications", "--app", package][..],
            &["wait", "notification:real|forged", "--app", package],
        ] {
            let (code, out, err) = rig.cli(args).await;
            assert_eq!(code, Some(0), "{args:?} {err}");
            assert!(out.contains(real), "{args:?} {out}");
            assert!(!out.contains("forged"), "{args:?} {out}");
        }
        rig.fake.answer_notifications(vec![up(vec![]), all.clone()]);
        std::fs::remove_file(rig.home.path().join("hook.jsonl")).ok();
        let watching = rig
            .watch(&["--on", "notification", "--app", package], &[])
            .await;
        let runs = watching.ran(1).await;
        a_few_looks().await;
        assert_eq!(watching.runs().len(), 1, "{:?}", watching.lines());
        assert_eq!(runs[0]["PHONEDRIVER_WATCH_APP"], package);
        rig.fake.answer_notifications(vec![all.clone()]);
    }
    let (_, out, _) = rig.cli(&["notifications"]).await;
    assert!(
        out.contains(r#""android" (dev.recheck.sys) · "S""#),
        "{out}"
    );
    let (code, out, _) = rig.cli(&["apps", "stop", "android"]).await;
    assert_ne!(code, Some(0), "{out}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_notification_fires_once_however_often_it_is_hidden_and_shown_again() {
    let old = notice("com.chat", "Bank", "code 555555", 4_000_000);
    let late = notice("com.chat", "Bank", "code 666666", 4_999_999);
    let new = notice("com.chat", "Bank", "code 777777", 5_000_500);
    let hidden = || up(vec![]);
    let mut lists = vec![up(vec![old.clone()]), hidden()];
    for _ in 0..3 {
        lists.push(up(vec![old.clone(), late.clone()]));
        lists.push(hidden());
    }
    for _ in 0..3 {
        lists.push(up(vec![new.clone(), old.clone(), late.clone()]));
        lists.push(hidden());
    }
    let last = lists.len();
    let fake = FakeDevice::new(vec![tree(&["Home"])]);
    fake.answer_notifications(lists);
    let rig = rig(fake).await;
    let watching = rig.watch(&["--on", "notification:code"], &[]).await;
    tokio::time::sleep(Duration::from_millis(600 * last as u64)).await;
    let runs = watching.runs();
    assert_eq!(runs.len(), 1, "{:?}", watching.lines());
    assert_eq!(runs[0]["PHONEDRIVER_WATCH_TEXT"], "code 777777");
}

fn withholding(packages: &[&str]) -> Notices {
    Notices {
        withheld: packages
            .iter()
            .map(|p| phonedriver_core::notice::Withheld {
                package: (*p).into(),
                other: "com.pay".into(),
            })
            .collect(),
        ..up(vec![])
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_watch_of_every_app_says_which_ones_it_cannot_hear() {
    for json in [false, true] {
        let fake = FakeDevice::new(vec![tree(&["Home"])]);
        fake.answer_notifications(vec![
            withholding(&["com.chat"]),
            withholding(&["com.chat"]),
            withholding(&["com.chat", "com.maps"]),
        ]);
        let rig = rig(fake).await;
        let flags: &[&str] = if json {
            &["--json", "--on", "notification:code"]
        } else {
            &["--on", "notification:code"]
        };
        let watching = rig.start(flags, &[]);
        watching.line("Maps · words withheld").await;
        a_few_looks().await;
        assert_eq!(
            watching.said("Chat · words withheld"),
            1,
            "{:?}",
            watching.lines()
        );
        assert_eq!(
            watching.said("Maps · words withheld"),
            1,
            "{:?}",
            watching.lines()
        );
        if json {
            let event: Value = serde_json::from_str(&watching.line("Maps · words").await).unwrap();
            assert_eq!(event["event"], "withheld");
            assert_eq!(event["app"], "com.maps");
        }
    }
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
    let mut watching = rig.start(&["--json", "--on", "app:Maps"], &[]);
    watching.line("\"watching\"").await;
    rig.fake.set_tree(showing("com.maps"));
    watching.line("\"fired\"").await;
    watching.ran(1).await;
    a_few_looks().await;
    watching.child.kill().unwrap();
    for line in watching.stdout() {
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
async fn a_stop_ends_it_while_the_first_look_waits_behind_another_call() {
    let rig = rig(FakeDevice::new(vec![tree(&["Home"])])).await;
    let d = rig.d.clone();
    let holding = tokio::spawn(async move {
        let wait = json!({"device": PHONE, "condition": {"appears": {"text": "Zzz"}}, "timeout_ms": 20_000});
        d.call("agent", "wait", wait).await
    });
    a_few_looks().await;
    for flags in [
        &["--on", "text:Never"][..],
        &["--json", "--on", "text:Never"],
    ] {
        let mut watching = rig.start(flags, &[]);
        a_few_looks().await;
        assert!(watching.lines().is_empty(), "{:?}", watching.lines());
        ask_to_stop(&watching.child);
        ask_to_stop(&watching.child);
        assert_eq!(
            exited(&mut watching.child, Duration::from_secs(5)).await,
            Some(0)
        );
        let last = watching.stdout().pop().expect("a last line");
        if flags[0] == "--json" {
            let last: Value = serde_json::from_str(&last).unwrap();
            assert_eq!(last["event"], "stopped", "{last}");
            assert_eq!(last["fired"], 0);
        } else {
            assert!(last.starts_with("ok stopped watching"), "{last}");
        }
    }
    assert!(
        !holding.is_finished(),
        "the other call still held the phone"
    );
    holding.abort();
}

/// Three notifications at once, a program that takes 4 s, and then a device that cannot be read.
async fn fired_three_and_broke(rig: &Rig, flags: &[&str]) -> Watching {
    rig.fake.answer_notifications(vec![up(Vec::new())]);
    let watching = rig.watch(flags, &[(HOOK_TAKES, "4000")]).await;
    rig.fake.answer_notifications(vec![up(vec![
        notice("com.chat", "c", "three", 5_000_003),
        notice("com.chat", "b", "two", 5_000_002),
        notice("com.chat", "a", "one", 5_000_001),
    ])]);
    watching.ran(1).await;
    rig.fake.answer_notifications(Vec::new());
    watching
}

#[tokio::test(flavor = "multi_thread")]
async fn an_error_ends_it_saying_how_many_firings_never_ran() {
    let rig = rig(FakeDevice::new(vec![tree(&["Home"])])).await;
    let mut watching = fired_three_and_broke(&rig, &["--on", "notification"]).await;
    assert_eq!(
        exited(&mut watching.child, Duration::from_secs(10)).await,
        Some(1)
    );
    watching.line("error: ").await;
    let out = watching.line("stopped watching").await;
    assert!(
        out.contains("on an error · 3 firings")
            && out.ends_with("the program did not run for 2 firings"),
        "{out}"
    );
    assert!(
        out.contains("the program of firing 1 is still running"),
        "{out}"
    );
    assert_eq!(watching.runs().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn with_json_an_error_still_ends_in_stopped_with_the_error() {
    let rig = rig(FakeDevice::new(vec![tree(&["Home"])])).await;
    let mut watching = fired_three_and_broke(&rig, &["--json", "--on", "notification"]).await;
    assert_eq!(
        exited(&mut watching.child, Duration::from_secs(10)).await,
        Some(1)
    );
    until("the hook's end", || {
        finished(&watching.log).exists().then_some(())
    })
    .await;
    let out = watching.stdout();
    let last: Value = serde_json::from_str(out.last().unwrap()).unwrap();
    assert_eq!(last["event"], "stopped", "{out:?}");
    assert_eq!((&last["fired"], &last["not_run"]), (&json!(3), &json!(2)));
    assert!(
        last["error"].as_str().unwrap().contains("notifications"),
        "{last}"
    );
    let (_, out, _) = rig
        .cli(&[
            "watch-phone",
            "--json",
            "--on",
            "app:Nothing",
            "--run",
            std::env::current_exe().unwrap().to_str().unwrap(),
        ])
        .await;
    let last: Value = serde_json::from_str(out.lines().last().expect("a stopped line")).unwrap();
    assert_eq!(last["event"], "stopped", "{out}");
    assert!(
        last["error"].as_str().unwrap().contains("Nothing"),
        "{last}"
    );
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn a_ctrl_break_to_the_watch_does_not_reach_the_program() {
    let rig = rig(FakeDevice::new(vec![showing("com.launcher")])).await;
    let mut watching = rig
        .watch(&["--on", "app:Maps"], &[(HOOK_TAKES, "3000")])
        .await;
    rig.fake.set_tree(showing("com.maps"));
    watching.ran(1).await;
    ask_to_stop(&watching.child);
    assert_eq!(
        exited(&mut watching.child, Duration::from_secs(5)).await,
        Some(0)
    );
    let last = watching.line("ok stopped watching").await;
    assert!(
        last.contains("the program of firing 1 is still running"),
        "{last}"
    );
    until("the program's own end", || {
        finished(&watching.log).exists().then_some(())
    })
    .await;
}

/// A real terminal: `^C` typed into it signals every process of the foreground group.
#[cfg(unix)]
#[allow(unsafe_code)]
#[tokio::test(flavor = "multi_thread")]
async fn ctrl_c_typed_at_a_terminal_stops_the_watch_and_not_the_running_program() {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::process::CommandExt;

    let rig = rig(FakeDevice::new(vec![showing("com.launcher")])).await;
    let (mut ours, mut theirs) = (-1, -1);
    let opened = unsafe {
        libc::openpty(
            &mut ours,
            &mut theirs,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(opened, 0, "{}", std::io::Error::last_os_error());
    let (ours, theirs) = unsafe { (OwnedFd::from_raw_fd(ours), OwnedFd::from_raw_fd(theirs)) };
    let log = rig.home.path().join("hook.jsonl");
    let me = std::env::current_exe().unwrap();
    let mut c = rig.command(&["watch-phone", "--on", "app:Maps", "--run"]);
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
        .env(HOOK_TAKES, "3000")
        .stdin(theirs.try_clone().unwrap())
        .stdout(theirs.try_clone().unwrap())
        .stderr(theirs.try_clone().unwrap());
    let terminal = theirs.as_raw_fd();
    unsafe {
        c.pre_exec(move || {
            if libc::setsid() < 0 || libc::ioctl(terminal, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = c.spawn().unwrap();
    drop((c, theirs));
    let printed = Arc::new(Mutex::new(Vec::new()));
    let mut keys = std::fs::File::from(ours.try_clone().unwrap());
    let out = reading(std::fs::File::from(ours), &printed);
    let mut watching = Watching {
        child,
        printed,
        log,
        out: Some(out),
    };
    watching.line("watching ").await;
    rig.fake.set_tree(showing("com.maps"));
    watching.ran(1).await;
    keys.write_all(b"\x03").unwrap();
    let last = watching.line("ok stopped watching").await;
    assert!(
        last.contains("the program of firing 1 is still running"),
        "{last}"
    );
    assert_eq!(
        exited(&mut watching.child, Duration::from_secs(5)).await,
        Some(0)
    );
    until("the program's own end", || {
        finished(&watching.log).exists().then_some(())
    })
    .await;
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
