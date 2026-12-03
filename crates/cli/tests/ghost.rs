use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{AppId, Device, DeviceEvent, LogReply, Touch};
use phonedriver_core::error::Error;
use phonedriver_core::geometry::{Point, Scale};
use phonedriver_core::perf::Reading;
use phonedriver_core::raw::RawTree;
use phonedriver_core::requests::Outcome;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use crate::fakes::{OneDevice, tree};
use crate::replay::{run, served_from};

const URL: &str = "http://127.0.0.1:4000";

struct Ghost {
    d: Arc<Daemon>,
    fake: Arc<FakeDevice>,
    lines: tokio::sync::mpsc::UnboundedReceiver<String>,
    watcher: JoinHandle<Result<Value, phonedriver::daemon::rpc::RpcError>>,
    home: tempfile::TempDir,
    is_ghost: bool,
}

fn device(first: RawTree) -> FakeDevice {
    FakeDevice::new(vec![first]).with_requests().with_perf()
}

async fn ghost(fake: FakeDevice, params: Value) -> Ghost {
    let home = tempfile::tempdir().unwrap();
    let fake = Arc::new(fake);
    let d = Daemon::new(
        Arc::new(OneDevice(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    let is_ghost = params["ghost"] == true;
    let (tx, lines) = tokio::sync::mpsc::unbounded_channel();
    let watcher = tokio::spawn({
        let d = d.clone();
        async move {
            phonedriver::daemon::progress::told(Some(tx), d.call("watcher", "teach", params)).await
        }
    });
    let mut g = Ghost {
        d,
        fake,
        lines,
        watcher,
        home,
        is_ghost,
    };
    assert_eq!(g.line().await, "watching Fake");
    g
}

impl Ghost {
    async fn line(&mut self) -> String {
        tokio::time::timeout(Duration::from_secs(5), self.lines.recv())
            .await
            .expect("a line within 5 s")
            .expect("the watching is still on")
    }

    async fn tap(&mut self, y: f32) -> String {
        let at = Point { x: 180.0, y };
        for _ in 0..500 {
            if self.fake.touch(Touch::Down { at }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        self.fake.touch(Touch::Up {
            from: at,
            to: at,
            ms: 60,
            fingers: 1,
        });
        loop {
            let line = self.line().await;
            if !line.trim_start().starts_with('!') {
                return line;
            }
        }
    }

    fn request(&self, id: &str, method: &str, path: &str, status: u16) {
        let log = self.fake.request_log();
        log.began(id, method, &format!("{URL}{path}"), &format!("{URL}/"));
        log.ended(id, Outcome::Status(status), Duration::from_millis(8));
    }

    /// Waits until the daemon has closed `n` windows: each close reads the crash log once.
    async fn closed(&self, n: usize) {
        for _ in 0..1000 {
            let reads = self
                .fake
                .calls()
                .iter()
                .filter(|c| matches!(c, Call::Logs(..)))
                .count();
            if reads >= n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("window {n} never closed");
    }

    async fn show(&self, next: RawTree) {
        self.fake.set_tree(next);
        self.fake.emit(DeviceEvent::WindowChanged { package: None });
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    async fn stop(self) -> (Value, tempfile::TempDir, Arc<FakeDevice>) {
        self.d
            .call(
                "someone else",
                "teach",
                json!({"stop": true, "ghost": self.is_ghost}),
            )
            .await
            .unwrap();
        (self.watcher.await.unwrap().unwrap(), self.home, self.fake)
    }
}

fn lines(done: &Value) -> Vec<String> {
    done["findings"]
        .as_array()
        .unwrap_or_else(|| panic!("no findings in {done}"))
        .iter()
        .map(|f| f["line"].as_str().unwrap().to_string())
        .collect()
}

fn frames(frames: u32, slow_ui: u32, worst_ms: u32) -> Reading {
    Reading {
        frames,
        janky: slow_ui,
        worst_ms,
        slow_ui,
        memory_kb: None,
        stall_ms: None,
        emulator: true,
        frames_unread: None,
    }
}

#[tokio::test]
async fn a_doubled_post_and_a_late_frame_run_are_each_named_with_their_step() {
    let fake = device(tree(&["Place order", "Recalculate"]));
    fake.queue_perf(frames(4, 0, 17));
    fake.queue_perf(frames(2, 0, 17));
    fake.queue_perf(frames(12, 1, 33));
    fake.queue_perf(frames(27, 25, 150));
    let mut g = ghost(fake, json!({"ghost": true})).await;
    assert_eq!(g.tap(130.0).await, "  1 tap \"Place order\"");
    g.request("a", "POST", "/api/order", 200);
    g.request("b", "POST", "/api/order", 200);
    g.show(tree(&["Place order", "Recalculate", "Order placed"]))
        .await;
    assert_eq!(g.tap(230.0).await, "  2 tap \"Recalculate\"");
    g.show(tree(&["Place order", "Recalculate", "Total updated"]))
        .await;
    let (done, _home, fake) = g.stop().await;
    let said = lines(&done);
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(
        said[0].starts_with(
            "step 1 tap \"Place order\": duplicate request: POST /api/order sent 2 times "
        ) && said[0].ends_with("ms apart, answered 200, 200"),
        "{said:?}"
    );
    assert_eq!(
        said[1],
        "step 2 tap \"Recalculate\": jank: 25 of 27 frames late on the UI thread, worst 150 ms"
    );
    assert_eq!(done["findings"][1]["step"], 2);
    assert_eq!(done["steps"].as_array().unwrap().len(), 2);
    let reads = fake
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::Perf(app, true) if *app == AppId("com.example".into())))
        .count();
    assert_eq!(
        reads, 4,
        "the start, the first touch with no window open, and each window"
    );
}

#[tokio::test]
async fn a_device_that_keeps_no_frame_times_is_watched_without_them_and_the_summary_says_so() {
    let fake = device(tree(&["Add to cart"]));
    fake.queue_perf(phonedriver_core::perf::Reading {
        memory_kb: Some(40_000),
        emulator: true,
        frames_unread: Some("this device keeps no frame times per app"),
        ..Default::default()
    });
    let mut g = ghost(fake, json!({"ghost": true})).await;
    g.tap(130.0).await;
    g.show(tree(&["Add to cart", "Added 1"])).await;
    let fake = g.fake.clone();
    let (done, ..) = g.stop().await;
    assert!(
        !done["signals"].to_string().contains("frame times"),
        "{done}"
    );
    assert!(
        done["missing"]
            .to_string()
            .contains("frame times: this device keeps no frame times per app"),
        "{done}"
    );
    let reads = fake
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::Perf(..)))
        .count();
    assert_eq!(reads, 1, "a device with no frame times is asked once");
}

#[tokio::test]
async fn a_clean_session_has_no_findings_and_says_what_it_watched() {
    let fake = device(tree(&["Add to cart"]));
    fake.queue_perf(frames(4, 0, 17));
    let mut g = ghost(fake, json!({"ghost": true})).await;
    g.tap(130.0).await;
    g.request("a", "POST", "/api/cart", 200);
    g.show(tree(&["Add to cart", "Added 1"])).await;
    g.tap(130.0).await;
    g.request("b", "POST", "/api/cart", 200);
    g.show(tree(&["Add to cart", "Added 2"])).await;
    let (done, ..) = g.stop().await;
    assert_eq!(lines(&done), Vec::<String>::new());
    assert!(done["watched_ms"].as_u64().is_some(), "{done}");
    let signals = done["signals"].to_string();
    for watched in ["touches", "screen", "requests", "frame times"] {
        assert!(signals.contains(watched), "{signals}");
    }
}

#[tokio::test]
async fn three_taps_on_a_dead_button_are_a_rage_tap_and_a_failure_nobody_showed_is_named() {
    let mut g = ghost(device(tree(&["Help", "Save"])), json!({"ghost": true})).await;
    for _ in 0..3 {
        g.tap(130.0).await;
    }
    g.tap(230.0).await;
    g.request("a", "POST", "/api/address", 422);
    let (done, ..) = g.stop().await;
    let said = lines(&done);
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(
        said[0].starts_with("steps 1-3 tap \"Help\": rage tap: 3 taps in "),
        "{said:?}"
    );
    assert_eq!(
        said[1],
        "step 4 tap \"Save\": error not shown: POST /api/address 422 in 8 ms, and the screen added no text"
    );
}

#[tokio::test]
async fn a_crash_is_named_with_the_step_that_caused_it() {
    let fake = device(tree(&["Open", "Boom"]));
    fake.answer_logs(LogReply::default());
    let mut g = ghost(fake, json!({"ghost": true})).await;
    g.tap(130.0).await;
    g.show(tree(&["Open", "Boom", "Opened"])).await;
    g.closed(1).await;
    g.fake.answer_logs(LogReply {
        text: String::new(),
        crash: Some("java.lang.IllegalStateException: boom at com.example.A.b(A.java:1)".into()),
        pid: None,
    });
    g.tap(230.0).await;
    g.show(tree(&["Home"])).await;
    let (done, ..) = g.stop().await;
    let said = lines(&done);
    assert!(
        said.contains(&"step 2 tap \"Boom\": crash: java.lang.IllegalStateException: boom at com.example.A.b(A.java:1)".to_string()),
        "{said:?}"
    );
    assert_eq!(
        said.iter().filter(|l| l.contains(": crash: ")).count(),
        1,
        "{said:?}"
    );
}

#[tokio::test]
async fn a_window_stays_open_while_the_app_is_still_late_in_its_frames() {
    let fake = device(tree(&["Recalculate"]));
    fake.answer_logs(LogReply::default());
    fake.queue_perf(frames(4, 0, 17));
    fake.queue_perf(frames(2, 0, 17));
    for late in [9, 19, 25, 25] {
        fake.queue_perf(frames(late + 1, late, 150));
    }
    fake.queue_perf(frames(27, 25, 150));
    let mut g = ghost(fake, json!({"ghost": true})).await;
    g.tap(130.0).await;
    g.closed(1).await;
    let (done, ..) = g.stop().await;
    assert_eq!(
        lines(&done),
        ["step 1 tap \"Recalculate\": jank: 25 of 27 frames late on the UI thread, worst 150 ms"]
    );
}

#[tokio::test]
async fn frames_drawn_between_two_steps_are_no_steps() {
    let fake = device(tree(&["Add to cart", "Recalculate"]));
    fake.answer_logs(LogReply::default());
    fake.queue_perf(frames(4, 0, 17));
    let mut g = ghost(fake, json!({"ghost": true})).await;
    g.tap(130.0).await;
    g.closed(1).await;
    g.fake.draw(frames(80, 67, 150));
    g.tap(130.0).await;
    g.closed(2).await;
    g.tap(230.0).await;
    g.fake.draw(frames(27, 25, 150));
    let (done, ..) = g.stop().await;
    assert_eq!(
        lines(&done),
        ["step 3 tap \"Recalculate\": jank: 25 of 27 frames late on the UI thread, worst 150 ms"]
    );
}

/// A device that drops off once a watch has read its crash log for the last time, as an emulator did at the end of a
/// sitting.
struct Unplugged(Arc<FakeDevice>);

#[async_trait]
impl DeviceSource for Unplugged {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        if self.0.calls().iter().any(|c| matches!(c, Call::Logs(..))) {
            return Ok(Vec::new());
        }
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

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_goes_away_as_a_watch_ends_loses_nothing_seen() {
    let fake = device(tree(&["Help"]));
    fake.answer_logs(LogReply::default());
    let fake = Arc::new(fake);
    let (home, socket) = served_from(Arc::new(Unplugged(fake.clone()))).await;
    let home = Arc::new(home);
    let (out, steps) = (home.path().join("g.md"), home.path().join("g.steps"));
    let args = [
        "ghost".to_string(),
        "--out".into(),
        out.display().to_string(),
        "--steps".into(),
        steps.display().to_string(),
    ];
    let watching = tokio::spawn({
        let (home, socket) = (home.clone(), socket.clone());
        async move {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            run(&home, &socket, &args).await
        }
    });
    let at = Point { x: 180.0, y: 130.0 };
    for _ in 0..1000 {
        if fake.touch(Touch::Down { at }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    fake.touch(Touch::Up {
        from: at,
        to: at,
        ms: 60,
        fingers: 1,
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (stopped, said) = run(&home, &socket, &["ghost", "--stop"]).await;
    assert!(stopped, "{said}");
    let (ok, shown) = watching.await.unwrap();
    assert!(ok, "{shown}");
    assert!(
        shown.contains("without the line that checks where it ends"),
        "{shown}"
    );
    let findings = std::fs::read_to_string(&out).unwrap_or_default();
    assert!(findings.contains("in 1 touched step"), "{findings}");
    let saved = std::fs::read_to_string(&steps).unwrap_or_default();
    assert!(saved.contains(r#""kind":"tap""#), "{saved}");
}

fn form(password: &str, status: &str) -> RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"{password}","desc":"Password","b":[0,200,360,260],"f":"vVeEFP","a":["tap","set_text"]}},
        {{"p":0,"w":1,"cls":"android.widget.Button","text":"Sign in","b":[0,300,360,360],"f":"vVe","a":["tap"]}},
        {{"p":0,"w":1,"cls":"android.widget.TextView","text":"{status}","b":[0,400,360,460],"f":"vVe"}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

#[tokio::test]
async fn a_password_a_person_typed_reaches_no_finding_step_line_or_file() {
    let secret = "pw0rdZx81qQ";
    let mut g = ghost(device(form("", "Welcome")), json!({"ghost": true})).await;
    g.tap(230.0).await;
    g.show(form("•••••••••••", "Welcome")).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    g.tap(330.0).await;
    g.request("a", "POST", &format!("/api/code/{secret}"), 401);
    g.request("b", "POST", &format!("/api/code/{secret}"), 401);
    g.fake.answer_logs(LogReply {
        text: String::new(),
        crash: Some(format!(
            "java.lang.IllegalStateException: {secret} at com.example.A.b(A.java:1)"
        )),
        pid: None,
    });
    let mut seen = Vec::new();
    let (tx, mut rest) = tokio::sync::mpsc::unbounded_channel::<String>();
    let mut live = std::mem::replace(&mut g.lines, tokio::sync::mpsc::unbounded_channel().1);
    let forward = tokio::spawn(async move {
        while let Some(line) = live.recv().await {
            let _ = tx.send(line);
        }
    });
    let (done, home, _) = g.stop().await;
    forward.abort();
    while let Ok(line) = rest.try_recv() {
        seen.push(line);
    }
    assert!(!done.to_string().contains(secret), "{done}");
    assert!(!seen.join("\n").contains(secret), "{seen:?}");
    let said = lines(&done).join("\n");
    assert!(
        said.contains("duplicate request: POST (path left out"),
        "{said}"
    );
    assert_eq!(
        done["steps"][1]["params"]["action"]["kind"], "type",
        "{done}"
    );
    for entry in walk(home.path()) {
        let text = String::from_utf8_lossy(&std::fs::read(&entry).unwrap()).into_owned();
        assert!(!text.contains(secret), "{}", entry.display());
    }
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.path().is_dir() {
            files.extend(walk(&entry.path()));
        } else {
            files.push(entry.path());
        }
    }
    files
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_a_watch_that_never_began_names_the_watch() {
    let fake = Arc::new(device(tree(&["Help"])));
    let (home, socket) = served_from(Arc::new(OneDevice(fake))).await;
    let (ok, said) = run(&home, &socket, &["ghost", "--stop"]).await;
    assert!(
        !ok && said.contains("nothing is being watched on fake:1"),
        "{said}"
    );
    let (ok, said) = run(&home, &socket, &["teach", "--stop"]).await;
    assert!(
        !ok && said.contains("nothing is being taught on fake:1"),
        "{said}"
    );
}

/// A sign-up form with the keyboard up, its action key named `key` as Gboard names it on the API 37 emulator.
fn typing(value: &str, key: &str) -> RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":2,"type":"input_method","bounds":[0,500,360,800]}},
        {{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"{value}","desc":"Email","b":[0,200,360,260],"f":"vVeEF","a":["tap","set_text"]}},
        {{"p":-1,"w":2,"cls":"android.widget.FrameLayout","b":[0,500,360,800],"f":"vVe"}},
        {{"p":2,"w":2,"cls":"android.widget.FrameLayout","id":"com.google.android.inputmethod.latin:id/{key}","desc":"Go","b":[300,720,355,780],"f":"vVe","a":["tap"]}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

impl Ghost {
    fn press(&self, x: f32, y: f32) {
        let at = Point { x, y };
        assert!(self.fake.touch(Touch::Down { at }));
        self.fake.touch(Touch::Up {
            from: at,
            to: at,
            ms: 60,
            fingers: 1,
        });
    }
}

#[tokio::test]
async fn a_form_sent_with_the_keyboards_action_key_is_a_step_and_is_watched() {
    let mut g = ghost(
        device(typing("", "key_pos_ime_action")),
        json!({"ghost": true}),
    )
    .await;
    g.tap(230.0).await;
    g.show(typing("ada@example.com", "key_pos_ime_action"))
        .await;
    g.press(100.0, 700.0);
    tokio::time::sleep(Duration::from_millis(1600)).await;
    g.press(320.0, 750.0);
    tokio::time::sleep(Duration::from_millis(200)).await;
    g.request("a", "POST", "/api/signup", 200);
    g.request("b", "POST", "/api/signup", 200);
    let (done, ..) = g.stop().await;
    let action = &done["steps"][1]["params"]["action"];
    assert_eq!(
        (&action["kind"], &action["submit"]),
        (&json!("type"), &json!(true)),
        "{done}"
    );
    assert_eq!(done["steps"].as_array().unwrap().len(), 2, "{done}");
    let said = lines(&done);
    assert!(
        said.len() == 1
            && said[0].starts_with("step 2 type ")
            && said[0].contains(" --submit: duplicate request: POST /api/signup sent 2 times "),
        "{said:?}"
    );
}

#[tokio::test]
async fn the_action_key_with_nothing_newly_typed_is_a_press_of_enter() {
    let g = ghost(
        device(typing("ada@example.com", "key_pos_ime_action")),
        json!({"ghost": true}),
    )
    .await;
    g.press(320.0, 750.0);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (done, ..) = g.stop().await;
    assert_eq!(
        done["steps"][0]["params"]["action"],
        json!({"kind": "press", "key": "enter"}),
        "{done}"
    );
    assert!(!done["missing"].to_string().contains("keyboard"), "{done}");
}

#[tokio::test]
async fn a_keyboard_that_does_not_name_its_action_key_is_said_not_to_be_watched() {
    let g = ghost(
        device(typing("ada@example.com", "key_pos_other")),
        json!({"ghost": true}),
    )
    .await;
    g.press(320.0, 750.0);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (done, ..) = g.stop().await;
    assert_eq!(done["steps"].as_array().unwrap().len(), 0, "{done}");
    assert!(
        done["missing"]
            .to_string()
            .contains("a key of this keyboard that sends a form"),
        "{done}"
    );
}

fn email(keyboard: bool) -> RawTree {
    if keyboard {
        return typing("", "key_pos_ime_action");
    }
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.EditText","desc":"Email","b":[0,200,360,260],"f":"vVeE","a":["tap","set_text"]},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"Search","b":[0,300,360,360],"f":"vVe","a":["tap"]}]}"#;
    RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
}

fn stalls_after_one_touch(first: RawTree) -> FakeDevice {
    let fake = device(first);
    fake.queue_perf(frames(4, 0, 17));
    fake.queue_perf(frames(2, 0, 17));
    fake.queue_perf(frames(29, 20, 129));
    fake
}

fn unjudged(done: &Value) {
    assert_eq!(lines(done), Vec::<String>::new(), "{done}");
    assert!(
        done["missing"]
            .to_string()
            .contains("jank on step 1: the keyboard opened or closed in it"),
        "{done}"
    );
}

#[tokio::test]
async fn a_tap_on_a_field_with_no_keyboard_up_is_not_judged_for_jank() {
    let mut g = ghost(stalls_after_one_touch(email(false)), json!({"ghost": true})).await;
    g.tap(230.0).await;
    let (done, ..) = g.stop().await;
    unjudged(&done);
}

#[tokio::test]
async fn a_step_after_which_the_keyboard_is_up_is_not_judged_for_jank() {
    let mut g = ghost(stalls_after_one_touch(email(false)), json!({"ghost": true})).await;
    g.tap(330.0).await;
    g.show(email(true)).await;
    let (done, ..) = g.stop().await;
    unjudged(&done);
}

#[tokio::test]
async fn a_step_that_closes_the_keyboard_is_not_judged_for_jank() {
    let mut g = ghost(stalls_after_one_touch(email(true)), json!({"ghost": true})).await;
    g.tap(230.0).await;
    g.show(email(false)).await;
    let (done, ..) = g.stop().await;
    unjudged(&done);
}

#[tokio::test]
async fn a_tap_on_a_field_while_the_keyboard_stays_up_is_judged_for_jank() {
    let mut g = ghost(stalls_after_one_touch(email(true)), json!({"ghost": true})).await;
    g.tap(230.0).await;
    let (done, ..) = g.stop().await;
    assert_eq!(lines(&done).len(), 1, "{done}");
}

#[tokio::test]
async fn nothing_but_reading_is_done_to_a_phone_a_ghost_watches() {
    let g = ghost(device(tree(&["Help"])), json!({"ghost": true})).await;
    let said =
        g.d.call(
            "watcher",
            "act",
            json!({"action": {"kind": "press", "key": "back"}}),
        )
        .await
        .unwrap_err()
        .message;
    assert!(
        said.contains("a ghost is watching") && said.contains("`phonedriver ghost --stop`"),
        "{said}"
    );
    g.d.call("watcher", "snapshot", json!({})).await.unwrap();
    let (_, _home, fake) = g.stop().await;
    assert!(
        !fake.calls().iter().any(|c| matches!(c, Call::Key(..))),
        "{:?}",
        fake.calls()
    );
}

#[tokio::test]
async fn each_stop_ends_only_its_own_kind_of_watching_and_each_says_its_own_name() {
    let g = ghost(device(tree(&["Help"])), json!({"ghost": true})).await;
    let second =
        g.d.call("watcher", "teach", json!({"ghost": true}))
            .await
            .unwrap_err()
            .message;
    assert!(
        second.contains("a ghost already watches") && second.contains("`phonedriver ghost --stop`"),
        "{second}"
    );
    let wrong =
        g.d.call("watcher", "teach", json!({"stop": true}))
            .await
            .unwrap_err()
            .message;
    assert!(wrong.contains("`phonedriver ghost --stop`"), "{wrong}");
    g.d.call("watcher", "teach", json!({"stop": true, "ghost": true}))
        .await
        .unwrap();
    g.watcher.await.unwrap().unwrap();
    let idle =
        g.d.call("watcher", "teach", json!({"stop": true, "ghost": true}))
            .await
            .unwrap_err()
            .message;
    assert!(idle.contains("nothing is being watched"), "{idle}");

    let g = ghost(device(tree(&["Help"])), json!({})).await;
    let wrong =
        g.d.call("watcher", "teach", json!({"stop": true, "ghost": true}))
            .await
            .unwrap_err()
            .message;
    assert!(wrong.contains("`phonedriver teach --stop`"), "{wrong}");
    let (done, ..) = g.stop().await;
    assert!(done.get("steps").is_some(), "{done}");
}

/// A served daemon with a ghost on the command line already watching it.
async fn watched_by_cli(
    args: &[&str],
) -> (
    Arc<FakeDevice>,
    Arc<tempfile::TempDir>,
    std::path::PathBuf,
    Watching,
) {
    let fake = device(tree(&["Help"]));
    fake.answer_logs(LogReply::default());
    let fake = Arc::new(fake);
    let (home, socket) = served_from(Arc::new(OneDevice(fake.clone()))).await;
    let home = Arc::new(home);
    let mut c = command(&home, &socket);
    c.current_dir(home.path())
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let watching = Watching(Some(c.spawn().unwrap()));
    for _ in 0..1000 {
        if fake.calls().iter().any(|c| matches!(c, Call::Perf(..))) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    (fake, home, socket, watching)
}

/// The command line watching in its own process, which is killed if a test gives up on it.
struct Watching(Option<std::process::Child>);

impl Watching {
    async fn ended(mut self) -> std::process::Output {
        let child = self.0.take().unwrap();
        let waited = tokio::task::spawn_blocking(move || child.wait_with_output().unwrap());
        tokio::time::timeout(Duration::from_secs(20), waited)
            .await
            .expect("the watching ended")
            .unwrap()
    }
}

impl Drop for Watching {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn command(home: &tempfile::TempDir, socket: &std::path::Path) -> std::process::Command {
    let mut c = std::process::Command::new(assert_cmd::cargo::cargo_bin("phonedriver"));
    c.env("PHONEDRIVER_HOME", home.path())
        .env("PHONEDRIVER_SOCKET", socket)
        .env_remove("PHONEDRIVER_SESSION")
        .env_remove("PHONEDRIVER_DEVICE")
        .env_remove("PHONEDRIVER_SECRET");
    c
}

async fn tapped(fake: &FakeDevice) {
    let at = Point { x: 180.0, y: 130.0 };
    for _ in 0..500 {
        if fake.touch(Touch::Down { at }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    fake.touch(Touch::Up {
        from: at,
        to: at,
        ms: 60,
        fingers: 1,
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_ghost_with_an_app_is_refused_before_the_app_is_touched() {
    let (fake, home, socket, watching) = watched_by_cli(&["ghost"]).await;
    let (ok, said) = run(&home, &socket, &["ghost", "--app", "com.example"]).await;
    assert!(!ok && said.contains("a ghost already watches"), "{said}");
    let (ok, said) = run(
        &home,
        &socket,
        &["teach", "t.steps", "--app", "com.example"],
    )
    .await;
    assert!(!ok && said.contains("a ghost already watches"), "{said}");
    assert!(
        !fake
            .calls()
            .iter()
            .any(|c| matches!(c, Call::Launch(..) | Call::Key(..) | Call::Gesture(..))),
        "{:?}",
        fake.calls()
    );
    run(&home, &socket, &["ghost", "--stop"]).await;
    assert!(watching.ended().await.status.success());
}

#[tokio::test(flavor = "multi_thread")]
async fn with_json_only_the_object_is_on_stdout() {
    let (fake, home, socket, watching) = watched_by_cli(&["ghost", "--json"]).await;
    tapped(&fake).await;
    run(&home, &socket, &["ghost", "--stop"]).await;
    let out = watching.ended().await;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let object: Value =
        serde_json::from_str(stdout.trim()).unwrap_or_else(|e| panic!("{e}: {stdout}"));
    assert!(object["findings"].is_array(), "{object}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("tap \"Help\""), "{stderr}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_findings_file_that_cannot_be_written_stops_the_ghost_before_it_begins() {
    let fake = Arc::new(device(tree(&["Help"])));
    let (home, socket) = served_from(Arc::new(OneDevice(fake.clone()))).await;
    let folder = home.path().join("folder");
    std::fs::create_dir(&folder).unwrap();
    let folder = folder.display().to_string();
    for args in [
        ["ghost", "--out", folder.as_str()],
        ["ghost", "--steps", folder.as_str()],
    ] {
        let (ok, said) = tokio::time::timeout(Duration::from_secs(20), run(&home, &socket, &args))
            .await
            .expect("refused at once");
        assert!(!ok && said.contains("is a folder"), "{said}");
    }
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
}

#[tokio::test(flavor = "multi_thread")]
async fn steps_are_saved_when_the_findings_file_fails_at_the_end() {
    let (fake, home, socket, watching) =
        watched_by_cli(&["ghost", "--out", "g.md", "--steps", "g.steps"]).await;
    tapped(&fake).await;
    std::fs::create_dir(home.path().join("g.md")).unwrap();
    run(&home, &socket, &["ghost", "--stop"]).await;
    let out = watching.ended().await;
    let shown = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!out.status.success(), "{shown}");
    assert!(
        shown.contains("cannot write g.md") && shown.contains("saved g.steps"),
        "{shown}"
    );
    let saved = std::fs::read_to_string(home.path().join("g.steps")).unwrap_or_default();
    assert!(saved.contains(r#""kind":"tap""#), "{saved}");
}

#[tokio::test]
async fn what_follows_a_touch_that_could_not_be_placed_is_no_earlier_steps() {
    let mut g = ghost(device(tree(&["Help"])), json!({"ghost": true})).await;
    g.tap(130.0).await;
    g.fake.touch(Touch::Unplaced { why: "nowhere" });
    tokio::time::sleep(Duration::from_millis(100)).await;
    g.request("a", "POST", "/api/order", 200);
    g.request("b", "POST", "/api/order", 200);
    let (done, ..) = g.stop().await;
    assert_eq!(lines(&done), Vec::<String>::new());
    assert!(
        done["missing"]
            .to_string()
            .contains("what a touch that was not saved led to, a crash included"),
        "{done}"
    );
}

#[tokio::test]
async fn a_plain_teaching_answers_with_no_findings_and_reads_no_performance() {
    let mut g = ghost(device(tree(&["Add"])), json!({})).await;
    g.tap(130.0).await;
    let (done, _home, fake) = g.stop().await;
    assert!(done.get("findings").is_none(), "{done}");
    assert!(!fake.calls().iter().any(|c| matches!(c, Call::Perf(..))));
}

#[tokio::test]
async fn a_device_with_no_touches_of_its_own_is_refused_by_what_ghost_needs() {
    let home = tempfile::tempdir().unwrap();
    let fake = Arc::new(device(tree(&["Add"])).without_touches());
    let d = Daemon::new(
        Arc::new(OneDevice(fake)),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    let said = d
        .call("watcher", "teach", json!({"ghost": true}))
        .await
        .unwrap_err()
        .message;
    assert!(
        said.starts_with(
            "ghost is not supported on this device: ghost watches the phone's own touches"
        ) && !said.contains("teach"),
        "{said}"
    );
}

#[tokio::test]
async fn a_request_after_a_touch_the_daemon_read_late_belongs_to_that_touchs_step() {
    let mut g = ghost(
        device(tree(&["Recalculate", "Coupon"])),
        json!({"ghost": true}),
    )
    .await;
    g.tap(130.0).await;
    g.fake.stall_trees(Duration::from_secs(3));
    tokio::time::sleep(Duration::from_secs(2)).await;
    let at = Point { x: 180.0, y: 230.0 };
    g.fake.touch(Touch::Down { at });
    g.fake.touch(Touch::Up {
        from: at,
        to: at,
        ms: 60,
        fingers: 1,
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    g.request("a", "POST", "/api/coupon", 422);
    g.fake.stall_trees(Duration::ZERO);
    while !g.line().await.contains("Coupon") {}
    let (done, _home, _fake) = g.stop().await;
    let flagged: Vec<(u64, &str)> = done["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| (f["step"].as_u64().unwrap(), f["kind"].as_str().unwrap()))
        .collect();
    assert_eq!(flagged, [(2, "error_not_shown")], "{done}");
}
