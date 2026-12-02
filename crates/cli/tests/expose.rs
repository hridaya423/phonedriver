use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use assert_cmd::cargo::CommandCargoExt;
use phonedriver::daemon::{Config, Daemon, socket};
use phonedriver::mcp::Mcp;
use phonedriver_core::device::Capabilities;
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::{Call, FakeDevice};
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, CallToolResult};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};

use crate::fakes::OneDevice;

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

fn settings() -> Arc<FakeDevice> {
    let fake = Arc::new(
        FakeDevice::new(vec![page("Settings", &["Network", "Display"])])
            .lacking(Capabilities::FRAMES),
    );
    fake.install(&[("com.example", "Example")]);
    fake.on_gesture(|_| Some(vec![page("Wi-Fi", &["Home net", "Office net"])]));
    fake
}

const TAP_NETWORK: &str = r#"{"method":"act","params":{"action":{"kind":"tap","target":{"text":"Network"}}},"summary":"tapped \"Network\"","changed":true}"#;
const WIFI_LANDMARK: &str = r#"{"landmark":true,"method":"wait","params":{"condition":{"appears":{"role":"heading","text":"Wi-Fi"}},"timeout_ms":400}}"#;
const OPENS: &str = r#"{"method":"act","params":{"action":{"kind":"launch","app":"com.example","grant":[],"restart":true}},"build":"1.0 (1)","summary":"restarted Example","changed":true}"#;

fn steps(lines: &[&str]) -> String {
    lines.iter().map(|l| format!("{l}\n")).collect()
}

fn folder_with(files: &[(&str, String)]) -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    let app = folder.path().join("paths/com.example");
    std::fs::create_dir_all(&app).unwrap();
    for (name, text) in files {
        std::fs::write(app.join(name), text).unwrap();
    }
    folder
}

fn test_socket(home: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(format!(
            r"\\.\pipe\phonedriver-test-{}-{}-expose",
            std::process::id(),
            home.file_name().unwrap().to_string_lossy()
        ))
    } else {
        home.join("run").join("d.sock")
    }
}

async fn daemon(fake: Arc<FakeDevice>) -> (tempfile::TempDir, PathBuf) {
    let home = tempfile::tempdir().unwrap();
    let daemon = Daemon::new(
        Arc::new(OneDevice(fake)),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    let socket = test_socket(home.path());
    let listener = socket::listen(&socket).await.unwrap();
    tokio::spawn(daemon.serve_on(listener));
    (home, socket)
}

struct Rig {
    _home: tempfile::TempDir,
    socket: PathBuf,
    client: rmcp::service::RunningService<rmcp::RoleClient, ()>,
}

async fn exposed(fake: Arc<FakeDevice>, folder: &Path) -> Rig {
    let (home, socket) = daemon(fake).await;
    let runs = phonedriver::expose::read(folder, "com.example").unwrap();
    let mcp = Mcp::new(Some(socket.clone()), "mcp-expose".into())
        .in_folder(folder.into())
        .exposing("com.example", runs);
    let (client_io, server_io) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        let running = mcp.serve(server_io).await.unwrap();
        let _ = running.waiting().await;
    });
    let client = ().serve(client_io).await.unwrap();
    Rig {
        _home: home,
        socket,
        client,
    }
}

impl Rig {
    async fn call(&self, tool: &str, args: Value) -> CallToolResult {
        self.client
            .call_tool(
                CallToolRequestParams::new(tool.to_string())
                    .with_arguments(args.as_object().unwrap().clone()),
            )
            .await
            .unwrap()
    }
}

fn text(r: &CallToolResult) -> String {
    r.content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect::<Vec<_>>()
        .join("\n")
}

fn gestures(fake: &FakeDevice) -> usize {
    fake.calls()
        .iter()
        .filter(|c| matches!(c, Call::Gesture(_)))
        .count()
}

/// Decision D305: each saved run of the app is a tool named after its file, its blanks are required string
/// arguments with their examples, and its description says where it goes. The ordinary tools stay beside them.
#[tokio::test(flavor = "multi_thread")]
async fn the_tools_are_the_apps_saved_runs_with_their_blanks_as_required_strings() {
    let folder = folder_with(&[
        ("wifi.steps", steps(&[TAP_NETWORK, WIFI_LANDMARK])),
        (
            "find-row.steps",
            steps(&[
                &TAP_NETWORK.replace("\"Network\"}", "\"{{row:Network}}\"}"),
                &WIFI_LANDMARK.replace("Wi-Fi", "{{title}}"),
            ]),
        ),
        ("notes.txt", "not a run".into()),
    ]);
    let rig = exposed(settings(), folder.path()).await;
    let tools = rig.client.list_all_tools().await.unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_ref()).collect();
    assert!(
        names.contains(&"tap") && names.contains(&"snapshot"),
        "{names:?}"
    );

    let find = tools.iter().find(|t| t.name == "find_row").unwrap();
    let schema = serde_json::to_value(&*find.input_schema).unwrap();
    assert_eq!(schema["required"], json!(["row", "title"]), "{schema}");
    assert_eq!(schema["properties"]["row"]["type"], "string", "{schema}");
    assert!(
        schema["properties"]["row"]["description"]
            .as_str()
            .unwrap()
            .contains("\"Network\""),
        "{schema}"
    );
    let d = find.description.as_deref().unwrap();
    assert!(!d.contains('\n') && d.chars().count() < 200, "{d}");
    assert!(d.contains("tap \"<row>\""), "{d}");

    let wifi = tools.iter().find(|t| t.name == "wifi").unwrap();
    let d = wifi.description.as_deref().unwrap();
    assert!(d.contains("→ \"Wi-Fi\""), "{d}");
    let schema = serde_json::to_value(&*wifi.input_schema).unwrap();
    assert!(
        schema["required"].as_array().is_none_or(Vec::is_empty),
        "{schema}"
    );

    let ours: usize = tools
        .iter()
        .filter(|t| ["wifi", "find_row"].contains(&t.name.as_ref()))
        .map(|t| {
            t.name.len()
                + t.description.as_deref().unwrap_or_default().len()
                + serde_json::to_string(&*t.input_schema).unwrap().len()
        })
        .sum();
    let all: usize = tools
        .iter()
        .map(|t| {
            t.name.len()
                + t.description.as_deref().unwrap_or_default().len()
                + serde_json::to_string(&*t.input_schema).unwrap().len()
        })
        .sum();
    eprintln!("the two exposed tools: {ours} of {all} characters of tools/list");
    assert!(ours < 700, "{ours}");
}

#[test]
fn a_folder_that_cannot_be_tools_is_refused_at_start_and_says_which_file_and_why() {
    let refused = |files: &[(&str, String)]| {
        let folder = folder_with(files);
        phonedriver::expose::read(folder.path(), "com.example").unwrap_err()
    };
    let none = refused(&[]);
    assert!(
        none.contains("no saved runs") && none.contains("save paths/com.example/<name>.steps"),
        "{none}"
    );
    let plain = steps(&[TAP_NETWORK]);
    let why = refused(&[("tap.steps", plain.clone())]);
    assert!(
        why.contains("tap.steps") && why.contains("already a tool"),
        "{why}"
    );
    let why = refused(&[
        ("sign-up.steps", plain.clone()),
        ("sign_up.steps", plain.clone()),
    ]);
    assert!(
        why.contains("sign-up.steps") && why.contains("sign_up.steps"),
        "{why}"
    );
    let why = refused(&[("2fa.steps", plain.clone())]);
    assert!(why.contains("2fa.steps"), "{why}");
    let why = refused(&[(
        "go.steps",
        steps(&[&TAP_NETWORK.replace("\"Network\"}", "\"{{from}}\"}")]),
    )]);
    assert!(why.contains("go.steps") && why.contains("from"), "{why}");
    let why = refused(&[(
        "login.steps",
        steps(&[
            r#"{"method":"act","params":{"action":{"kind":"type","secret":true,"secret_env":"HOME","into":{"text":"Field"}}}}"#,
        ]),
    )]);
    assert!(
        why.contains("login.steps") && why.contains("PHONEDRIVER_SECRET_"),
        "{why}"
    );
    let why = refused(&[("bad.steps", "not json\n".into())]);
    assert!(why.contains("bad.steps") && why.contains("line 1"), "{why}");
    let folder = folder_with(&[("wifi.steps", plain)]);
    let other = phonedriver::expose::read(folder.path(), "com.other").unwrap_err();
    assert!(other.contains("com.example"), "{other}");
}

/// Decision D306: a call goes down the whole run with its arguments as the blanks and answers in one line, where it
/// arrived; the screen only when asked.
#[tokio::test(flavor = "multi_thread")]
async fn a_call_replays_the_run_with_its_arguments_and_answers_in_one_short_line() {
    let fake = settings();
    let folder = folder_with(&[(
        "find_row.steps",
        steps(&[
            &TAP_NETWORK.replace("\"Network\"}", "\"{{row:Display}}\"}"),
            WIFI_LANDMARK,
        ]),
    )]);
    let rig = exposed(fake.clone(), folder.path()).await;

    let r = rig.call("find_row", json!({"row": "Network"})).await;
    let t = text(&r);
    assert_ne!(r.is_error, Some(true), "{t}");
    assert!(t.starts_with("arrived at \"Wi-Fi\" · 2 steps in "), "{t}");
    assert!(!t.contains("Home net") && !t.contains("last step"), "{t}");
    eprintln!("success reply: {} characters: {t}", t.chars().count());
    assert!(t.chars().count() < 120, "{t}");
    assert_eq!(gestures(&fake), 1);

    let r = rig
        .call("find_row", json!({"from": 2, "screen": true}))
        .await;
    let t = text(&r);
    assert_ne!(r.is_error, Some(true), "{t}");
    assert!(t.starts_with("arrived at \"Wi-Fi\" · 1 step in "), "{t}");
    assert!(t.contains("Home net"), "{t}");

    let r = rig.call("find_row", json!({})).await;
    let t = text(&r);
    assert_eq!(r.is_error, Some(true), "{t}");
    assert!(t.contains("row") && t.contains("\"Display\""), "{t}");
    let r = rig
        .call("find_row", json!({"row": "Network", "rwo": "x"}))
        .await;
    assert_eq!(r.is_error, Some(true), "{}", text(&r));
    assert!(text(&r).contains("rwo"), "{}", text(&r));
}

/// Decision D306: a run whose app drifted says which step failed and why, what ran, the screen now, and how to go
/// on: finish that step with the ordinary tools, then call the same tool with `from`.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_drifts_names_the_step_shows_the_screen_and_goes_on_with_from() {
    let fake = settings();
    let folder = folder_with(&[(
        "wifi.steps",
        steps(&[
            &TAP_NETWORK.replace("\"Network\"}", "\"Internet\"}"),
            WIFI_LANDMARK,
        ]),
    )]);
    let rig = exposed(fake.clone(), folder.path()).await;

    let r = rig.call("wifi", json!({})).await;
    let t = text(&r);
    assert_eq!(r.is_error, Some(true), "{t}");
    assert!(t.contains("step 1 of 2 (tap \"Internet\") failed"), "{t}");
    assert!(t.contains("\"Network\""), "the screen now: {t}");
    assert!(
        t.contains("then call wifi with from: 2 for the 1 step left"),
        "{t}"
    );
    assert!(!t.contains("--from") && !t.contains("replay"), "{t}");
    assert_eq!(gestures(&fake), 0);

    let r = rig.call("tap", json!({"target": "Network"})).await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    let r = rig.call("wifi", json!({"from": 2})).await;
    let t = text(&r);
    assert_ne!(r.is_error, Some(true), "{t}");
    assert!(t.starts_with("arrived at \"Wi-Fi\" · 1 step in "), "{t}");
}

const SETTINGS_AGAIN: &str = r#"{"landmark":true,"also_before":true,"method":"wait","params":{"condition":{"appears":{"role":"heading","text":"Settings"}},"timeout_ms":400}}"#;

/// The budget of a reply whose landmark was on screen before the last step: well under the 433 to 722 characters
/// `launch` with a path answered for the same runs on the emulator (D308).
const WEAK_END_CHARS: usize = 400;

/// Decision D308: a landmark the screen showed before the last step proves nothing, so the reply carries the last
/// step's own result instead, as a tap answers it: what it did and the elements it changed, cut to a few lines.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_ending_on_a_landmark_seen_before_answers_with_what_the_last_step_changed() {
    let fake = Arc::new(
        FakeDevice::new(vec![page("Settings", &["Network", "Display"])])
            .lacking(Capabilities::FRAMES),
    );
    fake.install(&[("com.example", "Example")]);
    let added: Vec<String> = (1..=12).map(|n| format!("Saved network {n}")).collect();
    fake.on_gesture(move |_| {
        let mut rows = vec!["Network", "Display"];
        rows.extend(added.iter().map(String::as_str));
        Some(vec![page("Settings", &rows)])
    });
    let folder = folder_with(&[("save_net.steps", steps(&[TAP_NETWORK, SETTINGS_AGAIN]))]);
    let rig = exposed(fake.clone(), folder.path()).await;

    let r = rig.call("save_net", json!({})).await;
    let t = text(&r);
    assert_ne!(r.is_error, Some(true), "{t}");
    eprintln!("weak end: {} characters: {t}", t.chars().count());
    assert!(t.starts_with("ended on \"Settings\""), "{t}");
    assert!(!t.contains("arrived") && !t.contains("no sign"), "{t}");
    assert!(
        t.contains("last step: tapped ") && t.contains("\"Network\" · "),
        "{t}"
    );
    assert!(!t.contains("device fake:1"), "{t}");
    assert!(t.contains("Saved network 1"), "{t}");
    assert!(!t.contains("Saved network 12"), "cut to a few lines: {t}");
    assert!(t.contains("lines not shown"), "{t}");
    assert!(t.chars().count() <= WEAK_END_CHARS, "{t}");
}

/// Decision D308: a last step that changed nothing is said plainly, since that is worth a look.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_whose_last_step_changed_nothing_says_so() {
    let fake = Arc::new(
        FakeDevice::new(vec![page("Settings", &["Network", "Display"])])
            .lacking(Capabilities::FRAMES),
    );
    fake.install(&[("com.example", "Example")]);
    let still = TAP_NETWORK.replace("\"changed\":true", "\"changed\":false");
    let folder = folder_with(&[("poke.steps", steps(&[&still, SETTINGS_AGAIN]))]);
    let rig = exposed(fake.clone(), folder.path()).await;

    let r = rig.call("poke", json!({})).await;
    let t = text(&r);
    assert_ne!(r.is_error, Some(true), "{t}");
    eprintln!("nothing changed: {} characters: {t}", t.chars().count());
    assert!(t.starts_with("ended on \"Settings\""), "{t}");
    assert!(
        t.contains("last step: tapped ")
            && t.contains("\"Network\", which changed nothing on screen"),
        "{t}"
    );
    assert!(t.chars().count() <= WEAK_END_CHARS, "{t}");
    assert_eq!(gestures(&fake), 1);
}

/// Decision D306: the last step failing leaves nothing to call again, and the reply says so.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_does_not_arrive_says_nothing_is_left() {
    let fake = settings();
    let folder = folder_with(&[(
        "wifi.steps",
        steps(&[TAP_NETWORK, &WIFI_LANDMARK.replace("Wi-Fi", "Bluetooth")]),
    )]);
    let rig = exposed(fake.clone(), folder.path()).await;
    let r = rig.call("wifi", json!({})).await;
    let t = text(&r);
    assert_eq!(r.is_error, Some(true), "{t}");
    assert!(t.contains("step 2 of 2"), "{t}");
    assert!(t.contains("nothing is left"), "{t}");
    assert!(!t.contains("from:"), "{t}");
}

/// A step refused because another session holds the device did not fail on the app: the reply keeps the device's
/// own hint (who holds it and how it is released) instead of telling the agent to finish the step by hand.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_refused_by_a_lease_says_who_holds_the_device_and_not_to_finish_by_hand() {
    let fake = settings();
    let folder = folder_with(&[(
        "wifi.steps",
        steps(&[
            TAP_NETWORK,
            &TAP_NETWORK.replace("Network", "Home net"),
            WIFI_LANDMARK,
        ]),
    )]);
    let rig = exposed(fake.clone(), folder.path()).await;
    let mut other = phonedriver::client::Client::connect_to(&rig.socket, "someone-else")
        .await
        .unwrap();
    other.call("snapshot", json!({})).await.unwrap();

    let r = rig.call("wifi", json!({"from": 2})).await;
    let t = text(&r);
    assert_eq!(r.is_error, Some(true), "{t}");
    assert!(t.contains("is leased by session someone-else"), "{t}");
    assert!(
        t.contains("Wait for session someone-else to release it"),
        "{t}"
    );
    assert!(!t.contains("by hand") && !t.contains("from:"), "{t}");
    assert_eq!(gestures(&fake), 0);
}

/// A run saved on another build stops before step 1 and names both builds, unless `any_build`.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_saved_on_another_build_stops_before_step_1_unless_any_build() {
    let fake = settings();
    fake.set_app_build("2.0 (2)");
    let folder = folder_with(&[("wifi.steps", steps(&[OPENS, TAP_NETWORK, WIFI_LANDMARK]))]);
    let rig = exposed(fake.clone(), folder.path()).await;
    let r = rig.call("wifi", json!({})).await;
    let t = text(&r);
    assert_eq!(r.is_error, Some(true), "{t}");
    assert!(t.contains("1.0 (1)") && t.contains("2.0 (2)"), "{t}");
    assert!(t.contains("call wifi with any_build: true"), "{t}");
    assert!(
        !fake
            .calls()
            .iter()
            .any(|c| matches!(c, Call::Launch(_) | Call::Relaunch(_) | Call::Gesture(_))),
        "{:?}",
        fake.calls()
    );
    let r = rig.call("wifi", json!({"any_build": true})).await;
    let t = text(&r);
    assert_ne!(r.is_error, Some(true), "{t}");
    assert!(t.starts_with("arrived at \"Wi-Fi\" · 3 steps"), "{t}");
}

#[tokio::test]
async fn a_server_that_ends_under_a_test_is_reported_with_its_exit_and_what_it_said() {
    let dir = tempfile::tempdir().unwrap();
    let started = tokio::spawn(async move {
        let (home, socket) = (dir.path().join("home"), dir.path().join("sock"));
        Served::start(dir.path(), &home, &socket, &[]).await;
    });
    let panic = started
        .await
        .expect_err("a folder with no saved run is not served")
        .into_panic();
    let said = panic.downcast_ref::<String>().cloned().unwrap_or_default();
    assert!(
        said.contains("while initialize waited: exit Ok(Ok(") && said.contains("stderr: error: "),
        "{said}"
    );
}

/// The server as a person starts it, over stdio, in the folder that holds `paths/`.
pub(crate) struct Served {
    child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    lines: tokio::io::Lines<tokio::io::BufReader<tokio::process::ChildStdout>>,
    said: Arc<Mutex<Vec<u8>>>,
    next: u64,
}

pub(crate) fn expose_command(
    folder: &Path,
    home: &Path,
    socket: &Path,
    env: &[(&str, &str)],
) -> std::process::Command {
    let mut c = std::process::Command::cargo_bin("phonedriver").unwrap();
    c.current_dir(folder)
        .env("PHONEDRIVER_HOME", home)
        .env("PHONEDRIVER_SOCKET", socket)
        .env_remove("PHONEDRIVER_SESSION")
        .env_remove("PHONEDRIVER_DEVICE")
        .env_remove("PHONEDRIVER_SECRET_1")
        .envs(env.iter().copied())
        .args(["expose", "com.example"]);
    c
}

impl Served {
    pub(crate) async fn start(
        folder: &Path,
        home: &Path,
        socket: &Path,
        env: &[(&str, &str)],
    ) -> Served {
        let mut child = tokio::process::Command::from(expose_command(folder, home, socket, env))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let lines = tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
        let said = Arc::new(Mutex::new(Vec::new()));
        let mut errors = child.stderr.take().unwrap();
        let kept = said.clone();
        tokio::spawn(async move {
            let mut chunk = [0u8; 4096];
            while let Ok(n @ 1..) = errors.read(&mut chunk).await {
                kept.lock().unwrap().extend_from_slice(&chunk[..n]);
            }
        });
        let mut s = Served {
            child,
            stdin,
            lines,
            said,
            next: 1,
        };
        s.request(
            "initialize",
            json!({"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}),
        )
        .await;
        s.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await;
        s
    }

    async fn send(&mut self, message: Value) {
        let line = format!("{message}\n");
        let written = match self.stdin.write_all(line.as_bytes()).await {
            Ok(()) => self.stdin.flush().await,
            failed => failed,
        };
        if let Err(e) = written {
            let method = message["method"].as_str().unwrap_or_default();
            self.ended(method, &format!("closed its input ({e})")).await;
        }
    }

    pub(crate) async fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        loop {
            let line =
                tokio::time::timeout(std::time::Duration::from_secs(60), self.lines.next_line())
                    .await;
            let line = match line {
                Ok(Ok(Some(line))) => line,
                Ok(Ok(None)) => self.ended(method, "closed its output").await,
                Ok(Err(e)) => self.ended(method, &format!("broke its output: {e}")).await,
                Err(_) => self.ended(method, "did not answer in 60 s").await,
            };
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["id"] == id {
                return v;
            }
        }
    }

    async fn ended(&mut self, method: &str, how: &str) -> ! {
        let status =
            tokio::time::timeout(std::time::Duration::from_secs(5), self.child.wait()).await;
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        panic!(
            "the server {how} while {method} waited: exit {status:?}, stderr: {}",
            String::from_utf8_lossy(&self.said.lock().unwrap())
        );
    }

    pub(crate) async fn call(&mut self, tool: &str, args: Value) -> (bool, String) {
        let r = self
            .request("tools/call", json!({"name": tool, "arguments": args}))
            .await;
        let t = r["result"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| c["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        (r["result"]["isError"] == true, format!("{t}{}", r["error"]))
    }

    pub(crate) async fn stop(mut self) {
        drop(self.stdin);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(20), self.child.wait()).await;
    }
}

fn everything_under(dir: &Path) -> String {
    let mut all = String::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            all += &everything_under(&path);
        } else if let Ok(bytes) = std::fs::read(&path) {
            all += &String::from_utf8_lossy(&bytes);
        }
    }
    all
}

/// Decision D307: a secret is never an argument. The tool says which variable must be set where the server runs, a
/// call without it fails before the first step and names it, and the typed text reaches no reply or file.
#[tokio::test(flavor = "multi_thread")]
async fn a_secret_is_read_from_the_servers_environment_and_a_call_without_it_runs_nothing() {
    const SECRET: &str = "hunter5-expose";
    let mut trees = vec![
        crate::fakes::field_tree("", true),
        crate::fakes::field_tree("", true),
    ];
    let dots = "•".repeat(SECRET.chars().count());
    trees.extend(std::iter::repeat_n(
        crate::fakes::field_tree(&dots, true),
        30,
    ));
    let fake = Arc::new(FakeDevice::new(trees));
    fake.install(&[("com.example", "Example")]);
    let (home, socket) = daemon(fake.clone()).await;
    let folder = folder_with(&[(
        "login.steps",
        steps(&[
            r#"{"method":"act","params":{"action":{"kind":"tap","target":{"text":"Field"}}}}"#,
            r#"{"method":"act","params":{"action":{"kind":"type","secret":true,"secret_env":"PHONEDRIVER_SECRET_1","into":{"text":"Field"}}}}"#,
        ]),
    )]);

    let mut served = Served::start(folder.path(), home.path(), &socket, &[]).await;
    let listed = served.request("tools/list", json!({})).await;
    let login = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "login")
        .unwrap()
        .clone();
    assert!(
        login["description"]
            .as_str()
            .unwrap()
            .contains("PHONEDRIVER_SECRET_1"),
        "{login}"
    );
    assert!(
        login["inputSchema"]["properties"]
            .as_object()
            .is_none_or(|p| !p.keys().any(|k| k.contains("SECRET"))),
        "{login}"
    );
    let (failed, t) = served.call("login", json!({})).await;
    assert!(failed, "{t}");
    assert!(
        t.contains("PHONEDRIVER_SECRET_1") && t.contains("nothing ran"),
        "{t}"
    );
    served.stop().await;
    assert_eq!(gestures(&fake), 0, "{:?}", fake.calls());

    let mut served = Served::start(
        folder.path(),
        home.path(),
        &socket,
        &[("PHONEDRIVER_SECRET_1", SECRET)],
    )
    .await;
    let (failed, t) = served.call("login", json!({})).await;
    assert!(!failed, "{t}");
    assert!(t.starts_with("ran 2 steps in "), "{t}");
    assert!(t.contains(" · last step: "), "{t}");
    assert!(!t.contains(SECRET), "{t}");
    let (_, screen) = served.call("snapshot", json!({})).await;
    assert!(!screen.contains(SECRET), "{screen}");
    served.stop().await;
    assert!(
        fake.calls().iter().any(|c| matches!(c, Call::Text(_))),
        "{:?}",
        fake.calls()
    );
    assert!(!everything_under(home.path()).contains(SECRET));
    assert!(!everything_under(folder.path()).contains(SECRET));
}

#[test]
fn expose_with_no_saved_runs_says_how_to_save_one_and_exits_non_zero() {
    let folder = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let out = expose_command(folder.path(), home.path(), &home.path().join("none"), &[])
        .output()
        .unwrap();
    let shown = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!out.status.success(), "{shown}");
    assert!(
        shown.contains("phonedriver save paths/com.example/<name>.steps"),
        "{shown}"
    );
}

/// `--list` prints the tools as a person reads them and exits, without a device.
#[test]
fn list_prints_each_tool_with_its_arguments_examples_description_and_file() {
    let folder = folder_with(&[
        (
            "find-row.steps",
            steps(&[
                &TAP_NETWORK.replace("\"Network\"}", "\"{{row:Network}}\"}"),
                &WIFI_LANDMARK.replace("Wi-Fi", "{{title}}"),
            ]),
        ),
        (
            "login.steps",
            steps(&[
                r#"{"method":"act","params":{"action":{"kind":"type","secret":true,"secret_env":"PHONEDRIVER_SECRET_1","into":{"text":"Field"}}}}"#,
            ]),
        ),
    ]);
    let home = tempfile::tempdir().unwrap();
    let mut c = expose_command(folder.path(), home.path(), &home.path().join("none"), &[]);
    let out = c.arg("--list").output().unwrap();
    let shown = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.status.success(),
        "{shown}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    for line in [
        "find_row(row, title)",
        "  row: like \"Network\"",
        "  2 steps: tap \"<row>\" → \"<title>\"",
        "  paths/com.example/find-row.steps",
        "login()",
        "PHONEDRIVER_SECRET_1",
    ] {
        assert!(shown.contains(line), "{line:?} in\n{shown}");
    }
    eprintln!("{shown}");

    let empty = tempfile::tempdir().unwrap();
    let mut c = expose_command(empty.path(), home.path(), &home.path().join("none"), &[]);
    let out = c.arg("--list").output().unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains("phonedriver save paths/com.example/<name>.steps")
    );
}

/// Decision D305, as D131 does for `launch` with a path: a run saved without its app's launch has the app opened
/// first, so the tool works from any screen; a run that launches it is opened once.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_does_not_open_its_app_has_it_opened_first() {
    for (file, opened) in [
        (steps(&[TAP_NETWORK, WIFI_LANDMARK]), 1),
        (
            steps(&[
                &OPENS.replace("1.0 (1)", "2.0 (2)"),
                TAP_NETWORK,
                WIFI_LANDMARK,
            ]),
            1,
        ),
    ] {
        let fake = settings();
        fake.set_app_build("2.0 (2)");
        let folder = folder_with(&[("wifi.steps", file)]);
        let rig = exposed(fake.clone(), folder.path()).await;
        let r = rig.call("wifi", json!({})).await;
        assert_ne!(r.is_error, Some(true), "{}", text(&r));
        let calls = fake.calls();
        let launches = calls
            .iter()
            .filter(|c| matches!(c, Call::Launch(_) | Call::Relaunch(_)))
            .count();
        let first = calls
            .iter()
            .position(|c| matches!(c, Call::Launch(_) | Call::Relaunch(_)));
        let tapped = calls.iter().position(|c| matches!(c, Call::Gesture(_)));
        assert_eq!(launches, opened, "{calls:?}");
        assert!(first < tapped, "{calls:?}");
    }
}

/// Decision D324: a call that goes on with `from` fills the row in the step it starts at, and finds that row by its
/// text, not by the id the run was saved with.
#[tokio::test(flavor = "multi_thread")]
async fn from_goes_on_with_a_row_found_by_the_filled_in_text() {
    let rows = || {
        let mut nodes = vec![
            r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#
                .to_string(),
        ];
        for n in 40..=52u32 {
            let top = 100 + (n - 40) * 50;
            nodes.push(format!(
                r#"{{"p":0,"w":1,"cls":"android.widget.TextView","id":"com.example:id/row_{n}","text":"Row {n}","b":[0,{top},360,{}],"f":"vVe","a":["tap"]}}"#,
                top + 50
            ));
        }
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[{}]}}"#,
            nodes.join(",")
        );
        RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
    };
    let fake = Arc::new(FakeDevice::new(vec![rows(); 40]).lacking(Capabilities::FRAMES));
    fake.install(&[("com.example", "Example")]);
    let folder = folder_with(&[(
        "open_row.steps",
        steps(&[
            r#"{"method":"act","params":{"action":{"kind":"tap","target":{"text":"Row 41"}}},"summary":"tapped \"Row 41\"","changed":false}"#,
            r#"{"method":"act","params":{"action":{"kind":"tap","target":{"id":"com.example:id/row_40","text":"Row {{row:40}}"}}},"summary":"tapped \"Row 40\"","changed":false}"#,
        ]),
    )]);
    let rig = exposed(fake.clone(), folder.path()).await;
    let r = rig.call("open_row", json!({"from": 2, "row": "52"})).await;
    let t = text(&r);
    assert_ne!(r.is_error, Some(true), "{t}");
    assert_eq!(gestures(&fake), 1, "{t}");
    let y = fake
        .calls()
        .iter()
        .find_map(|c| match c {
            Call::Gesture(g) => Some(g.fingers[0][0].at.y),
            _ => None,
        })
        .unwrap();
    assert!(
        (700.0..750.0).contains(&y),
        "Row 52 is at 700 to 750, the tap at {y}: {t}"
    );
}
