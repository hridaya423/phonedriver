use crate::fakes;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fakes::{OneDevice, PNG, field_tree, pixel_device, tree};
use phonedriver::client::Client;
use phonedriver::daemon::{Config, Daemon, socket};
use phonedriver::mcp::Mcp;
use phonedriver_core::raw::RawTree;
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, CallToolResult, ProgressNotificationParam};
use serde_json::{Value, json};

struct Rig {
    home: tempfile::TempDir,
    socket: PathBuf,
    client: rmcp::service::RunningService<rmcp::RoleClient, Heard>,
    heard: Heard,
}

#[derive(Clone, Default)]
struct Heard(Arc<std::sync::Mutex<Vec<ProgressNotificationParam>>>);

impl rmcp::ClientHandler for Heard {
    async fn on_progress(
        &self,
        params: ProgressNotificationParam,
        _context: rmcp::service::NotificationContext<rmcp::RoleClient>,
    ) {
        self.0.lock().unwrap().push(params);
    }
}

async fn rig(trees: Vec<RawTree>) -> Rig {
    rig_with(pixel_device(trees)).await
}

async fn rig_with(device: Arc<dyn phonedriver_core::device::Device>) -> Rig {
    rig_on(Arc::new(OneDevice(device))).await
}

async fn rig_on(source: Arc<dyn phonedriver::daemon::DeviceSource>) -> Rig {
    rig_built(source, None, None, false).await
}

/// A server advertising the compact profile's six operations (`PHONEDRIVER_MCP_PROFILE=compact`, decision D1324).
async fn rig_compact(trees: Vec<RawTree>) -> Rig {
    rig_built(Arc::new(OneDevice(pixel_device(trees))), None, None, true).await
}

async fn rig_compact_on(source: Arc<dyn phonedriver::daemon::DeviceSource>) -> Rig {
    rig_built(source, None, None, true).await
}

async fn rig_built(
    source: Arc<dyn phonedriver::daemon::DeviceSource>,
    files: Option<&Path>,
    pinned: Option<&str>,
    compact: bool,
) -> Rig {
    let home = tempfile::tempdir().unwrap();
    let daemon = Daemon::new(
        source,
        Config {
            home: home.path().to_path_buf(),
        },
    );
    let socket = test_socket(home.path(), "daemon.sock");
    let listener = socket::listen(&socket).await.unwrap();
    tokio::spawn(daemon.serve_on(listener));
    let (client_io, server_io) = tokio::io::duplex(1 << 20);
    let mut mcp = Mcp::new(Some(socket.clone()), "mcp-test".into()).in_folder(home.path().into());
    if let Some(files) = files {
        mcp = mcp.with_files(files.to_path_buf());
    }
    if let Some(device) = pinned {
        mcp = mcp.pinned(Some(device.into()));
    }
    mcp = mcp.compact(compact);
    tokio::spawn(async move {
        let running = mcp.serve(server_io).await.unwrap();
        let _ = running.waiting().await;
    });
    let heard = Heard::default();
    let client = heard.clone().serve(client_io).await.unwrap();
    Rig {
        home,
        socket,
        client,
        heard,
    }
}

impl Rig {
    async fn call(&self, tool: &'static str, args: Value) -> CallToolResult {
        self.client
            .call_tool(
                CallToolRequestParams::new(tool).with_arguments(args.as_object().unwrap().clone()),
            )
            .await
            .unwrap()
    }

    /// The rmcp client gives a progress token with every request, so this is what a call was told while it ran.
    async fn call_told(&self, tool: &'static str, args: Value) -> (CallToolResult, Vec<String>) {
        let before = self.heard.0.lock().unwrap().len();
        let result = self.call(tool, args).await;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let heard = self.heard.0.lock().unwrap()[before..].to_vec();
        assert!(
            heard
                .windows(2)
                .all(|w| w[0].progress_token == w[1].progress_token),
            "{heard:?}"
        );
        assert!(
            heard.windows(2).all(|w| w[0].progress < w[1].progress),
            "progress only grows: {heard:?}"
        );
        let said = heard.into_iter().map(|p| p.message.unwrap()).collect();
        (result, said)
    }

    async fn daemon(
        &self,
        method: &str,
        params: Value,
    ) -> Result<Value, phonedriver::client::Failure> {
        let mut c = Client::connect_to(&self.socket, "mcp-test").await.unwrap();
        c.call(method, params).await
    }
}

fn texts(r: &CallToolResult) -> Vec<String> {
    r.content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect()
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(files(&p));
        } else {
            out.push(p);
        }
    }
    out
}

#[tokio::test]
async fn tools_list_is_the_tools_with_short_descriptions_and_the_cli_required_arguments() {
    let rig = rig(vec![tree(&["One"])]).await;
    let tools = rig.client.list_all_tools().await.unwrap();
    let mut required: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for t in &tools {
        let d = t.description.as_deref().unwrap_or_default();
        let limit = match t.name.as_ref() {
            "shell" => 450,
            "screenshot" => 400,
            "batch" => 340,
            _ => 300,
        };
        assert!(
            !d.is_empty() && d.chars().count() < limit,
            "{}: {d}",
            t.name
        );
        let mut r: Vec<String> = t
            .input_schema
            .get("required")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        r.sort();
        required.insert(t.name.to_string(), r);
    }
    let want: BTreeMap<String, Vec<String>> = [
        ("apps", vec![]),
        ("devices", vec![]),
        ("snapshot", vec![]),
        ("screenshot", vec![]),
        ("replay", vec!["file"]),
        ("tap", vec!["target"]),
        ("type", vec!["text"]),
        ("swipe", vec![]),
        ("scroll", vec!["direction"]),
        ("press", vec!["key"]),
        ("launch", vec![]),
        ("wait", vec![]),
        ("batch", vec!["steps"]),
        ("checkpoint", vec!["action"]),
        ("set", vec!["fields"]),
        ("clipboard", vec![]),
        ("shell", vec!["command"]),
        ("setting", vec![]),
        ("logs", vec![]),
        ("network", vec![]),
    ]
    .into_iter()
    .map(|(n, r)| (n.to_string(), r.into_iter().map(String::from).collect()))
    .collect();
    assert_eq!(required, want);
}

#[tokio::test]
async fn snapshot_is_one_text_block_equal_to_what_the_cli_prints() {
    let rig = rig(vec![tree(&["One", "Two"])]).await;
    rig.daemon("snapshot", json!({})).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    let r = rig.call("snapshot", json!({})).await;
    assert_ne!(r.is_error, Some(true), "{r:?}");
    let got = texts(&r);
    assert_eq!(got.len(), 1, "{r:?}");
    assert_eq!(r.content.len(), 1);
    let cli = rig.daemon("snapshot", json!({})).await.unwrap();
    assert_eq!(got[0], cli["text"].as_str().unwrap());
    assert!(got[0].contains("@e1 button \"One\""), "{}", got[0]);
}

#[tokio::test]
async fn screenshot_is_one_png_image_block_and_one_text_block_with_size_and_scale() {
    let rig = rig(vec![tree(&["One"])]).await;
    let r = rig.call("screenshot", json!({})).await;
    assert_ne!(r.is_error, Some(true), "{r:?}");
    assert_eq!(r.content.len(), 2, "{r:?}");
    let image = r.content.iter().find_map(|c| c.as_image()).expect("image");
    assert_eq!(image.mime_type, "image/png");
    use base64::Engine;
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(&image.data)
            .unwrap(),
        PNG
    );
    assert_eq!(texts(&r), vec!["360x800 at scale 1".to_string()]);
}

#[tokio::test]
async fn an_error_is_is_error_with_the_message_and_the_hint() {
    let rig = rig(vec![tree(&["One"])]).await;
    let r = rig.call("tap", json!({"target": "@e99"})).await;
    assert_eq!(r.is_error, Some(true), "{r:?}");
    let want = rig
        .daemon(
            "act",
            json!({"action": {"kind": "tap", "target": {"ref": "e99"}}, "settle": true}),
        )
        .await
        .unwrap_err();
    let hint = want.hint().expect("stale_ref has a hint");
    assert!(hint.contains("phonedriver snapshot"));
    assert_eq!(
        texts(&r),
        vec![format!(
            "{}\nhint: Call `snapshot` to read the screen, then use its refs; refs are per session.",
            want.message()
        )]
    );
    assert!(texts(&r)[0].contains("e99"));
}

#[tokio::test]
async fn a_secret_typed_over_mcp_reaches_no_reply_no_trace_and_no_file() {
    let rig = rig(vec![field_tree("", false), field_tree("hunter2", false)]).await;
    rig.call("snapshot", json!({})).await;
    let r = rig
        .call(
            "type",
            json!({"text": "hunter2", "into": "@e1", "secret": true}),
        )
        .await;
    assert_ne!(r.is_error, Some(true), "{r:?}");
    let all = serde_json::to_string(&r).unwrap();
    assert!(!all.contains("hunter2"), "{all}");
    assert!(all.contains("verified"), "{all}");
    let bad = rig
        .call(
            "type",
            json!({"text": "hunter2", "into": "@e9", "secret": true}),
        )
        .await;
    assert!(!serde_json::to_string(&bad).unwrap().contains("hunter2"));
    for f in files(rig.home.path()) {
        if f.extension().is_some_and(|e| e == "sock") {
            continue;
        }
        let text = std::fs::read(&f).unwrap();
        assert!(
            !String::from_utf8_lossy(&text).contains("hunter2"),
            "{} holds the secret",
            f.display()
        );
    }
}

async fn leased_by(socket: &Path) -> Value {
    let mut c = Client::connect_to(socket, "probe").await.unwrap();
    c.call("devices", json!({})).await.unwrap()[0]["leased_by"].clone()
}

#[tokio::test]
async fn closing_the_mcp_connection_releases_its_lease_without_a_release_call() {
    let rig = rig(vec![tree(&["One"])]).await;
    rig.call("snapshot", json!({})).await;
    assert_eq!(leased_by(&rig.socket).await, "mcp-test");
    let Rig {
        socket,
        client,
        home: _home,
        heard: _,
    } = rig;
    client.cancel().await.unwrap();
    for _ in 0..100 {
        if leased_by(&socket).await.is_null() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("the lease of the closed MCP server is still held");
}

fn travel(call: &phonedriver_core::testing::Call) -> f32 {
    let phonedriver_core::testing::Call::Gesture(g) = call else {
        panic!("{call:?}")
    };
    let path = &g.fingers[0];
    (path[0].at.y - path[path.len() - 1].at.y).abs()
}

#[test]
fn calls_sent_together_run_one_at_a_time_in_the_order_they_were_sent() {
    for _ in 0..5 {
        let rt = phonedriver::mcp::server_runtime().unwrap();
        rt.block_on(async {
            let fake = Arc::new(phonedriver_core::testing::FakeDevice::new(vec![tree(&[
                "One",
            ])]));
            let rig = rig_with(fake.clone()).await;
            let swipe = |d: f64| rig.call("swipe", json!({"direction": "up", "distance": d}));
            let (a, b, c, d) = tokio::join!(swipe(0.1), swipe(0.2), swipe(0.3), swipe(0.4));
            for r in [a, b, c, d] {
                assert_ne!(r.is_error, Some(true), "{r:?}");
            }
            let spans: Vec<f32> = fake.calls().iter().map(travel).collect();
            assert_eq!(spans.len(), 4);
            assert!(spans.windows(2).all(|w| w[0] < w[1]), "{spans:?}");
        });
    }
}

#[tokio::test]
async fn the_tool_list_every_turn_re_reads_fits_a_budget_and_hides_what_agents_never_used() {
    let rig = rig(vec![tree(&["One"])]).await;
    let tools = rig.client.list_all_tools().await.unwrap();
    let total: usize = tools
        .iter()
        .map(|t| {
            t.name.len()
                + t.description.as_deref().unwrap_or_default().len()
                + serde_json::to_string(&*t.input_schema).unwrap().len()
        })
        .sum();
    assert!(
        total <= 6_450,
        "MCP tool names, descriptions and input schemas use {total} bytes (6,747 before D1301). Every turn re-reads them."
    );
    let full = serde_json::to_string(&tools).unwrap().len();
    assert!(
        full <= 8_480,
        "tools/list as sent is {full} bytes (8,776 before D1301)"
    );
    for t in &tools {
        let text = serde_json::to_string(&*t.input_schema).unwrap();
        for hidden in [
            "\"device\"",
            "\"max_lines\"",
            "\"role\"",
            "\"distance\"",
            "\"resume\"",
            "\"autonomous\"",
        ] {
            assert!(!text.contains(hidden), "{}: {hidden}", t.name);
        }
    }
    let snapshot = tools.iter().find(|t| t.name == "snapshot").unwrap();
    let words = snapshot.description.as_deref().unwrap_or_default();
    assert!(
        words.contains("refs name elements for other tools") && words.contains("accessibility"),
        "{words}"
    );
    let r = rig
        .call("snapshot", json!({"max_lines": 2, "interactive": true}))
        .await;
    assert_ne!(r.is_error, Some(true), "{:?}", texts(&r));
}

/// What the list costs an agent on every turn: a tool's name, its description and its input schema (the budget
/// test's count). The compact profile is opt-in and has to be a fraction of it (decision D1324).
fn list_bytes(tools: &[rmcp::model::Tool]) -> usize {
    tools
        .iter()
        .map(|t| {
            t.name.len()
                + t.description.as_deref().unwrap_or_default().len()
                + serde_json::to_string(&*t.input_schema).unwrap().len()
        })
        .sum()
}

#[tokio::test]
async fn the_compact_profile_lists_six_operations_for_less_than_half_the_default_list() {
    let full = rig(vec![tree(&["One"])]).await;
    let list = full.client.list_all_tools().await.unwrap();
    let default = list_bytes(&list);
    assert_eq!(list.len(), 20, "the default list stays what it was");
    let compact = rig_compact(vec![tree(&["One"])]).await;
    let six = compact.client.list_all_tools().await.unwrap();
    let mut names: Vec<&str> = six.iter().map(|t| t.name.as_ref()).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "batch",
            "devices",
            "replay",
            "screenshot",
            "snapshot",
            "wait"
        ]
    );
    let bytes = list_bytes(&six);
    assert!(
        bytes * 2 < default,
        "the compact list is {bytes} bytes against the default's {default}: it has to cost less than half"
    );
    assert!(
        bytes <= 3_120,
        "the compact list is {bytes} bytes, about {} tokens at the 2.6 characters per token the audit measured (1,200 was the target)",
        bytes * 10 / 26
    );
    let required: BTreeMap<&str, Vec<&str>> = six
        .iter()
        .map(|t| {
            let r = t
                .input_schema
                .get("required")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            (t.name.as_ref(), r)
        })
        .filter(|(_, r): &(&str, Vec<&str>)| !r.is_empty())
        .collect();
    assert_eq!(
        required,
        BTreeMap::from([("batch", vec!["steps"]), ("replay", vec!["file"])]),
        "a call is told which of its arguments it has to give"
    );
    for t in &six {
        let text = serde_json::to_string(&*t.input_schema).unwrap();
        assert!(!text.contains("\"device\""), "{}: {text}", t.name);
    }
    let batch = six.iter().find(|t| t.name == "batch").unwrap();
    let words = batch.description.as_deref().unwrap_or_default();
    for step in [
        "Tap: `target`",
        "`long` ms",
        "Swipe: `direction`, or `from` and `to`",
        "after a list reorders",
    ] {
        assert!(words.contains(step), "{step}: {words}");
    }
}

/// The compact profile's instructions carry the two sentences the default's carry: the device the calls already go
/// to, and the saved paths, which go on the lead sentence of either profile (decision D1324).
#[tokio::test]
async fn the_compact_instructions_keep_the_pinned_device_and_the_lead_sentence() {
    let trees = vec![tree(&["One"])];
    let plain = rig_compact(trees.clone()).await;
    let said = plain
        .client
        .peer_info()
        .unwrap()
        .instructions
        .clone()
        .unwrap();
    assert!(
        said.starts_with("Operate an Android or iOS device."),
        "{said}"
    );
    assert!(!said.contains("The device is already set"), "{said}");
    assert!(
        said.chars().count() <= 600,
        "{} characters: {said}",
        said.chars().count()
    );
    let pinned = rig_built(
        Arc::new(OneDevice(pixel_device(trees))),
        None,
        Some("fake:1"),
        true,
    )
    .await;
    let said = pinned
        .client
        .peer_info()
        .unwrap()
        .instructions
        .clone()
        .unwrap();
    assert!(
        said.contains("The device is already set to `fake:1`."),
        "{said}"
    );
    let tools = pinned.client.list_all_tools().await.unwrap();
    let devices = tools.iter().find(|t| t.name == "devices").unwrap();
    assert_eq!(
        devices.description.as_deref(),
        Some("List devices. Calls already go to the set device."),
        "{:?}",
        devices.input_schema
    );
    assert!(
        !serde_json::to_string(&*devices.input_schema)
            .unwrap()
            .contains("\"use\""),
        "{:?}",
        devices.input_schema
    );
}

/// A compact server answers a whole flow in one request, and a tool the list leaves out is still taken: the profile
/// changes what the list shows and nothing else (decision D1324).
#[tokio::test]
async fn a_compact_server_runs_a_flow_in_one_batch_and_still_takes_a_tool_it_does_not_list() {
    let fake = Arc::new(phonedriver_core::testing::FakeDevice::new(vec![
        field_tree("hi", false),
    ]));
    let rig = rig_compact_on(Arc::new(OneDevice(fake.clone()))).await;
    let r = rig.call("snapshot", json!({})).await;
    assert_ne!(r.is_error, Some(true), "{:?}", texts(&r));
    let r = rig
        .call(
            "batch",
            json!({"steps": [
                {"tool": "tap", "target": "@e1"},
                {"tool": "type", "text": "hi", "into": "@e1", "submit": true},
                {"tool": "press", "key": "enter"},
                {"tool": "wait", "condition": "settled"},
            ]}),
        )
        .await;
    assert_ne!(r.is_error, Some(true), "{r:?}");
    let text = texts(&r).join("\n");
    assert!(text.starts_with("ok 4 steps"), "{text}");
    assert!(text.contains("\n1. tapped @e1"), "{text}");
    assert!(text.contains("\n2. typed into @e1"), "{text}");
    assert!(text.contains("\n4. screen settled"), "{text}");
    assert!(
        fake.calls()
            .iter()
            .any(|c| matches!(c, phonedriver_core::testing::Call::Gesture(_))),
        "{:?}",
        fake.calls()
    );
    let r = rig.call("tap", json!({"target": "Field"})).await;
    assert_ne!(r.is_error, Some(true), "{:?}", texts(&r));
}

/// The compact `batch` says a text target is found on the screen as its step runs. After a list reorders, the tap
/// follows that element, where the ref the snapshot gave would name a place (decision D1324).
#[tokio::test]
async fn a_text_target_in_a_batch_follows_its_element_after_a_reorder() {
    let fake = Arc::new(phonedriver_core::testing::FakeDevice::new(vec![tree(&[
        "One", "Two",
    ])]));
    let rig = rig_compact_on(Arc::new(OneDevice(fake.clone()))).await;
    rig.call("snapshot", json!({})).await;
    fake.set_tree(tree(&["Two", "One"]));
    let r = rig
        .call(
            "batch",
            json!({"steps": [{"tool": "tap", "target": "Two"}]}),
        )
        .await;
    assert_ne!(r.is_error, Some(true), "{:?}", texts(&r));
    let phonedriver_core::testing::Call::Gesture(gesture) = &fake.calls()[0] else {
        panic!("{:?}", fake.calls())
    };
    let at = gesture.fingers[0][0].at;
    assert!(
        at.y < 200.0,
        "Two is the first row now, and the tap stayed at {at:?}"
    );
}

#[tokio::test]
async fn a_batch_over_mcp_runs_the_steps_and_returns_one_numbered_reply() {
    let rig = rig(vec![field_tree("", false), field_tree("hi", false)]).await;
    rig.call("snapshot", json!({})).await;
    let r = rig
        .call(
            "batch",
            json!({"steps": [
                {"tool": "tap", "target": "@e1"},
                {"tool": "type", "text": "hi", "submit": true},
                {"tool": "press", "key": "enter"},
            ]}),
        )
        .await;
    assert_ne!(r.is_error, Some(true), "{r:?}");
    let text = texts(&r).join("\n");
    assert!(text.starts_with("ok 3 steps"), "{text}");
    assert!(text.contains("\n1. tapped @e1"), "{text}");
    assert!(text.contains("\n2. typed into @e1"), "{text}");
    assert!(text.contains("\n3. pressed enter"), "{text}");
}

#[tokio::test]
async fn a_secret_typed_as_a_batch_step_or_before_a_then_reaches_no_reply_and_no_file() {
    let rig = rig(vec![field_tree("", false), field_tree("hunter2", false)]).await;
    rig.call("snapshot", json!({})).await;
    let r = rig
        .call(
            "batch",
            json!({"steps": [
                {"tool": "type", "text": "hunter2", "into": "@e1", "secret": true},
                {"tool": "press", "key": "enter"}
            ]}),
        )
        .await;
    assert_ne!(r.is_error, Some(true), "{r:?}");
    let all = serde_json::to_string(&r).unwrap();
    assert!(!all.contains("hunter2"), "{all}");
    assert!(all.contains("1. typed into @e1"), "{all}");
    let r = rig
        .call(
            "type",
            json!({"text": "hunter2", "into": "@e1", "secret": true, "then": ["@e1"]}),
        )
        .await;
    assert_ne!(r.is_error, Some(true), "{r:?}");
    let all = serde_json::to_string(&r).unwrap();
    assert!(!all.contains("hunter2"), "{all}");
    assert!(all.contains("2. tapped @e1"), "{all}");
    for f in files(rig.home.path()) {
        if f.extension().is_some_and(|e| e == "sock") {
            continue;
        }
        let text = std::fs::read(&f).unwrap();
        assert!(
            !String::from_utf8_lossy(&text).contains("hunter2"),
            "{} holds the secret",
            f.display()
        );
    }
}

/// A `files` call with no folder set can only be refused, so the tool is not in the list every turn re-reads until
/// one is; a call that names it anyway gets the refusal that says how to set one.
#[tokio::test]
async fn a_file_is_refused_until_the_person_names_a_folder_and_says_how() {
    let rig = rig(vec![tree(&["One"])]).await;
    let tools = rig.client.list_all_tools().await.unwrap();
    assert!(
        tools.iter().all(|t| t.name != "files"),
        "{:?}",
        tools.iter().map(|t| t.name.to_string()).collect::<Vec<_>>()
    );
    let r = rig.call("files", json!({"push": "cat.png"})).await;
    assert_eq!(r.is_error, Some(true), "{r:?}");
    assert!(
        texts(&r)[0].starts_with(
            "no folder is allowed for files: set PHONEDRIVER_FILES to the one folder files may go to and come from"
        ),
        "{r:?}"
    );
}

#[tokio::test]
async fn replay_saves_what_the_session_did_and_runs_it_again_step_by_step() {
    use phonedriver_core::testing::Call;
    let fake = Arc::new(phonedriver_core::testing::FakeDevice::new(vec![tree(&[
        "One", "Two",
    ])]));
    let rig = rig_with(fake.clone()).await;
    let taps = || {
        fake.calls()
            .iter()
            .filter(|c| matches!(c, Call::Gesture(_)))
            .count()
    };
    let file = rig.home.path().join("run.steps");
    let path = file.to_str().unwrap();
    let r = rig
        .call("replay", json!({"file": path, "save": true}))
        .await;
    assert!(texts(&r)[0].starts_with("nothing to save"), "{r:?}");

    rig.call("snapshot", json!({})).await;
    rig.call("tap", json!({"target": "@e1"})).await;
    rig.call("tap", json!({"target": "Two"})).await;
    assert_eq!(taps(), 2);
    let r = rig
        .call("replay", json!({"file": path, "save": true}))
        .await;
    assert_eq!(
        texts(&r),
        [format!(
            "saved 2 steps to {path}\n1. tap \"One\"\n2. tap \"Two\"\nthe file holds one step a line: delete the line of a step that was a detour"
        )]
    );
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(
        saved
            .lines()
            .next()
            .unwrap()
            .contains(r#""target":{"role":"button","text":"One"}"#),
        "{saved}"
    );
    let r = rig
        .call("replay", json!({"file": path, "save": true}))
        .await;
    assert!(texts(&r)[0].ends_with("is as it was)"), "{r:?}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), saved);

    let r = rig.call("replay", json!({"file": path})).await;
    let text = texts(&r).join("\n");
    assert_ne!(r.is_error, Some(true), "{text}");
    assert!(text.starts_with("replayed 2 steps in "), "{text}");
    assert!(text.contains("\n1. tapped @e1 \"One\""), "{text}");
    assert!(text.contains("screen now:\n"), "{text}");
    assert_eq!(taps(), 4);

    let more = format!(
        "{saved}{}\n{}\n{}\n",
        json!({"method": "act", "params": {"action": {"kind": "tap", "target": {"text": "Gone"}}}}),
        json!({"method": "act", "params": {"action": {"kind": "tap", "target": {"text": "One"}}}, "changed": true}),
        json!({"method": "act", "params": {"action": {"kind": "tap", "target": {"text": "Two"}}}}),
    );
    std::fs::write(&file, more).unwrap();
    let r = rig.call("replay", json!({"file": path})).await;
    let text = texts(&r).join("\n");
    assert_eq!(r.is_error, Some(true), "{text}");
    assert!(
        text.starts_with("step 3 of 5 (tap \"Gone\") failed: no element matches \"Gone\""),
        "{text}"
    );
    assert!(text.contains("\n2. tapped @e2 \"Two\""), "{text}");
    assert!(
        text.contains(
            "Do step 3 yourself, then `replay` the same file with `from` 4 for the 2 steps left."
        ),
        "{text}"
    );
    assert_eq!(taps(), 6);

    let r = rig.call("replay", json!({"file": path, "from": 4})).await;
    let text = texts(&r).join("\n");
    assert!(
        text.starts_with("step 4 of 5 (tap \"One\") failed: it changed nothing this time; when it was saved it changed the screen"),
        "{text}"
    );
    let r = rig.call("replay", json!({"file": path, "from": 5})).await;
    assert!(texts(&r)[0].starts_with("replayed 1 step in "), "{r:?}");
    let r = rig.call("replay", json!({"file": path, "from": 6})).await;
    assert!(texts(&r)[0].contains("there is no step 6"), "{r:?}");
}

#[tokio::test]
async fn replay_saves_only_a_steps_file_inside_its_folder_and_over_nothing_but_steps() {
    let fake = Arc::new(phonedriver_core::testing::FakeDevice::new(vec![tree(&[
        "One",
    ])]));
    let rig = rig_with(fake).await;
    let outside = tempfile::tempdir().unwrap();
    let env_file = outside.path().join("project.steps");
    std::fs::write(&env_file, "API_KEY=keep\n").unwrap();
    let notes = rig.home.path().join("notes.steps");
    std::fs::write(&notes, "my notes, not steps\n").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&env_file, rig.home.path().join("link.steps")).unwrap();
        std::os::unix::fs::symlink(outside.path(), rig.home.path().join("out")).unwrap();
    }
    let save = async |file: &str| {
        rig.call("snapshot", json!({})).await;
        rig.call("tap", json!({"target": "One"})).await;
        rig.call("replay", json!({"file": file, "save": true}))
            .await
    };
    let absolute = env_file.to_str().unwrap().to_string();
    let mut refused = vec![
        (absolute.as_str(), "inside"),
        ("../x.steps", "`..`"),
        ("run.txt", ".steps"),
        ("notes.steps", "not a steps file"),
    ];
    if cfg!(unix) {
        refused.push(("link.steps", "link"));
        refused.push(("out/project.steps", "inside"));
    }
    for (file, why) in refused {
        let r = save(file).await;
        let text = texts(&r).join("\n");
        assert_eq!(r.is_error, Some(true), "{file}: {text}");
        assert!(text.contains(why), "{file}: {text}");
    }
    assert_eq!(
        std::fs::read_to_string(&env_file).unwrap(),
        "API_KEY=keep\n"
    );
    assert_eq!(
        std::fs::read_to_string(&notes).unwrap(),
        "my notes, not steps\n"
    );
    assert!(!outside.path().join("x.steps").exists());
    assert!(!rig.home.path().join("run.txt").exists());

    let r = save("run.steps").await;
    assert!(texts(&r)[0].starts_with("saved "), "{r:?}");
    let r = save("run.steps").await;
    assert!(texts(&r)[0].starts_with("saved "), "{r:?}");
    let inside = rig.home.path().join("run.steps");
    let r = save(inside.to_str().unwrap()).await;
    assert!(texts(&r)[0].starts_with("saved "), "{r:?}");
}

fn test_socket(home: &std::path::Path, name: &str) -> std::path::PathBuf {
    if cfg!(windows) {
        let scope = home.file_name().unwrap().to_string_lossy();
        std::path::PathBuf::from(format!(
            r"\\.\pipe\phonedriver-test-{}-{scope}-{name}",
            std::process::id()
        ))
    } else {
        home.join("run").join(name)
    }
}

#[tokio::test]
async fn progress_names_the_replay_step_and_never_carries_text_given_to_the_call() {
    let rig = rig(vec![
        field_tree("", false),
        field_tree("hunter2-typed", false),
    ])
    .await;
    rig.call("snapshot", json!({})).await;
    let file = rig.home.path().join("run.steps");
    std::fs::write(
        &file,
        format!(
            "{}\n{}\n",
            json!({"method": "act", "params": {"action": {"kind": "type", "text": "hunter2-typed"}}}),
            json!({"method": "wait", "params": {"condition": {"appears": {"text": "hunter2-awaited", "role": null}}, "timeout_ms": 2400}}),
        ),
    )
    .unwrap();
    let (r, said) = rig
        .call_told("replay", json!({"file": file.to_str().unwrap()}))
        .await;
    assert_eq!(r.is_error, Some(true), "{r:?}");
    assert_eq!(said, ["replay: step 2 of 2 · 2s"]);

    let (_, said) = rig
        .call_told(
            "wait",
            json!({"condition": "hunter2-awaited", "timeout_ms": 2400}),
        )
        .await;
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(!said[0].contains("hunter2"), "{said:?}");
}

fn refusal(r: &CallToolResult) -> Value {
    Value::Object(r.meta.as_ref().expect("no _meta on the result").0.clone())["phonedriver"].clone()
}

#[tokio::test]
async fn a_refused_tool_result_carries_its_code_name_and_data_in_meta() {
    let rig = rig(vec![tree(&["One"])]).await;
    rig.call("snapshot", json!({})).await;
    let missing = rig.call("tap", json!({"target": "Nothing here"})).await;
    assert_eq!(missing.is_error, Some(true), "{missing:?}");
    let m = refusal(&missing);
    assert_eq!(m["code"], json!(-32007), "{m}");
    assert_eq!(m["name"], json!("not_found"), "{m}");
    assert!(m["hint"].as_str().is_some_and(|h| !h.is_empty()), "{m}");
    let text = &texts(&missing)[0];
    assert!(text.starts_with(m["message"].as_str().unwrap()), "{m}");
    assert!(
        text.contains(&format!("hint: {}", m["hint"].as_str().unwrap())),
        "{m}"
    );
    assert!(m.get("screen").is_none(), "{m}");
    for k in ["screen", "code_name", "hint"] {
        assert!(m["data"].get(k).is_none(), "{m}");
    }

    let unknown = rig
        .call("tap", json!({"target": "One", "colour": "red"}))
        .await;
    assert_eq!(unknown.is_error, Some(true), "{unknown:?}");
    assert_eq!(refusal(&unknown)["code"], json!(-32602));
    assert_eq!(refusal(&unknown)["name"], json!("invalid_params"));

    let ok = rig.call("snapshot", json!({})).await;
    assert!(ok.meta.is_none(), "{ok:?}");
}

#[tokio::test]
async fn a_secret_that_fails_to_type_is_not_in_the_refusal_meta() {
    let rig = rig(vec![tree(&["One"])]).await;
    rig.call("snapshot", json!({})).await;
    let r = rig
        .call(
            "type",
            json!({"text": "hunter2-hunter2", "into": "Nothing", "secret": true}),
        )
        .await;
    assert_eq!(r.is_error, Some(true), "{r:?}");
    assert!(!serde_json::to_string(&r).unwrap().contains("hunter2"));
}

#[tokio::test]
async fn the_sdks_verbs_are_tools_the_server_has_and_arguments_it_takes() {
    use std::collections::BTreeSet;
    let spec: Value =
        serde_json::from_str(include_str!("../../../packaging/sdk/verbs.json")).unwrap();
    let sample = |t: &str| -> Value {
        match t {
            "string" => json!("One"),
            "int" => json!(1),
            "number" => json!(0.5),
            "bool" => json!(true),
            "string[]" => json!(["One"]),
            "map" => json!({"k": "v"}),
            "fields" => json!([{"field": "One", "value": "x"}]),
            "steps" => json!([{"tool": "press", "key": "back"}]),
            t if t.starts_with("enum:") => json!(t[5..].split('|').next().unwrap()),
            t => panic!("verbs.json has a type this test does not know: {t}"),
        }
    };
    let rig = rig(vec![tree(&["One", "Two"])]).await;
    rig.call("snapshot", json!({})).await;
    let mut used: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for v in spec["verbs"].as_array().unwrap() {
        let name = v["name"].as_str().unwrap();
        let Some(tool) = v["tool"].as_str() else {
            continue;
        };
        let mut base = v["fixed"].as_object().cloned().unwrap_or_default();
        for p in v["positional"].as_array().unwrap() {
            let wire = p["wire"].as_str().or(p["name"].as_str()).unwrap();
            base.insert(wire.into(), sample(p["type"].as_str().unwrap()));
        }
        let mut tries: Vec<(Option<String>, serde_json::Map<String, Value>)> =
            vec![(None, base.clone())];
        let served = v["options"].as_array().unwrap().iter();
        for o in served.filter(|o| o["sdk_only"] != true) {
            let mut args = base.clone();
            let wire = o["name"].as_str().unwrap();
            args.insert(wire.into(), sample(o["type"].as_str().unwrap()));
            tries.push((Some(wire.into()), args));
        }
        for (option, args) in tries {
            let (called, args) = match v["step"].as_str() {
                Some(step) => {
                    let mut s = args.clone();
                    s.insert("tool".into(), json!(step));
                    ("batch", json!({"steps": [s]}))
                }
                None => (tool, Value::Object(args.clone())),
            };
            let r = rig
                .call(Box::leak(called.to_string().into_boxed_str()), args.clone())
                .await;
            let said = texts(&r).join("\n");
            for refused in [
                "do not fit the tool",
                "unknown field",
                "missing field",
                "no such tool",
                "wrong type",
            ] {
                assert!(
                    !said.contains(refused),
                    "{name} with {option:?} is not what the server takes ({refused}): {said}"
                );
            }
            let entry = used.entry(called.to_string()).or_default();
            if v["step"].is_null() {
                entry.extend(args.as_object().unwrap().keys().cloned());
            } else {
                entry.insert("steps".into());
            }
        }
    }
    let skipped = |tool: &str| -> BTreeSet<String> {
        spec["not_in_sdk"][tool]
            .as_array()
            .into_iter()
            .flatten()
            .map(|a| a.as_str().unwrap().to_string())
            .collect()
    };
    let unwrapped: BTreeSet<&str> = spec["unwrapped_tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t.as_str().unwrap())
        .collect();
    for t in rig.client.list_all_tools().await.unwrap() {
        let tool = t.name.to_string();
        let Some(mine) = used.get(&tool) else {
            assert!(
                unwrapped.contains(tool.as_str()),
                "the server has a tool `{tool}` that packaging/sdk/verbs.json neither wraps nor lists under unwrapped_tools"
            );
            continue;
        };
        let listed: BTreeSet<String> = t
            .input_schema
            .get("properties")
            .and_then(Value::as_object)
            .map(|p| p.keys().cloned().collect())
            .unwrap_or_default();
        for arg in listed {
            assert!(
                mine.contains(&arg) || arg == "device" || skipped(&tool).contains(&arg),
                "`{tool}` takes `{arg}` and packaging/sdk/verbs.json neither has it nor lists it under not_in_sdk"
            );
        }
    }
}

/// The instructions are in every turn's static prefix beside the tool list, so they have a budget too (D1010). What
/// only one platform needs is in the reply that meets it: `logs` with `net` and a `wait` for a request say how an iOS
/// Simulator app is watched.
#[tokio::test]
async fn the_instructions_fit_a_budget_and_leave_one_platform_s_detail_to_the_reply_that_needs_it()
{
    let rig = rig(vec![tree(&["One"])]).await;
    let text = rig
        .client
        .peer_info()
        .unwrap()
        .instructions
        .clone()
        .unwrap();
    assert!(
        text.chars().count() <= 600,
        "{} characters: {text}",
        text.chars().count()
    );
    assert!(!text.contains("iOS Simulator"), "{text}");
    assert!(
        text.contains("request:<path>") && text.contains("`net: true`"),
        "{text}"
    );
}

async fn refused(rig: &Rig, tool: &'static str, args: Value) -> String {
    let r = rig.call(tool, args.clone()).await;
    assert_eq!(r.is_error, Some(true), "{tool} {args}: {r:?}");
    texts(&r).join("\n")
}

#[tokio::test]
async fn plain_text_into_a_password_field_is_refused_briefly_in_the_tool_s_words() {
    let rig = rig(vec![field_tree("", true)]).await;
    rig.call("snapshot", json!({})).await;
    let said = refused(&rig, "type", json!({"text": "x", "into": "Field"})).await;
    assert!(said.contains("hint: Use `secret: true`."), "{said}");
    assert!(
        said.contains("test value you make up needs no asking"),
        "{said}"
    );
    assert!(!said.contains("--") && !said.contains("MCP"), "{said}");
    let first = said.lines().take(2).collect::<Vec<_>>().join("\n");
    assert!(
        first.chars().count() <= 190,
        "{}: {first}",
        first.chars().count()
    );
}

/// A client that speaks the protocol as lines, so a test can cancel a call the way a client does when its person
/// presses Esc: `notifications/cancelled` with the request's id.
struct Lines {
    write: tokio::io::WriteHalf<tokio::io::DuplexStream>,
    lines: tokio::io::Lines<tokio::io::BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>>,
}

impl Lines {
    async fn open(socket: &Path) -> Lines {
        Self::open_with(socket, json!({})).await
    }

    async fn open_with(socket: &Path, capabilities: Value) -> Lines {
        use tokio::io::AsyncBufReadExt;
        let (client_io, server_io) = tokio::io::duplex(1 << 20);
        let mcp = Mcp::new(Some(socket.to_path_buf()), "mcp-lines".into());
        tokio::spawn(async move {
            let running = mcp.serve(server_io).await.unwrap();
            let _ = running.waiting().await;
        });
        let (read, write) = tokio::io::split(client_io);
        let mut c = Lines {
            write,
            lines: tokio::io::BufReader::new(read).lines(),
        };
        c.send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": capabilities, "clientInfo": {"name": "lines", "version": "0"}
        }}))
        .await;
        c.lines.next_line().await.unwrap().unwrap();
        c.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await;
        c
    }

    async fn send(&mut self, message: Value) {
        use tokio::io::AsyncWriteExt;
        self.write
            .write_all(format!("{message}\n").as_bytes())
            .await
            .unwrap()
    }

    async fn call(&mut self, id: u64, tool: &str, args: Value) {
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": tool, "arguments": args}}))
            .await
    }

    async fn cancel(&mut self, id: u64) {
        self.send(json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": id, "reason": "Esc"}}))
            .await
    }

    /// The next request the server sends the client, such as `elicitation/create`.
    async fn asked(&mut self) -> Value {
        loop {
            let line: Value =
                serde_json::from_str(&self.lines.next_line().await.unwrap().unwrap()).unwrap();
            if line.get("method").is_some() && line.get("id").is_some() {
                return line;
            }
        }
    }

    /// The text of the reply to `id`, and every reply to another id read on the way.
    async fn reply(&mut self, id: u64) -> (String, Vec<Value>) {
        let mut others = Vec::new();
        loop {
            let line: Value =
                serde_json::from_str(&self.lines.next_line().await.unwrap().unwrap()).unwrap();
            if line["id"] == id {
                let text = line["result"]["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                return (text, others);
            }
            if line.get("id").is_some() {
                others.push(line);
            }
        }
    }
}

#[tokio::test]
async fn a_cancelled_batch_stops_before_its_next_step_and_the_next_reply_shows_what_it_did() {
    let fake = Arc::new(phonedriver_core::testing::FakeDevice::new(vec![tree(&[
        "One", "Two",
    ])]));
    fake.on_gesture(|_| Some(vec![tree(&["One", "Two", "Saved"])]));
    let rig = rig_with(fake.clone()).await;
    let mut c = Lines::open(&rig.socket).await;
    c.call(2, "snapshot", json!({})).await;
    c.reply(2).await;
    let taps = || {
        fake.calls()
            .iter()
            .filter(|call| matches!(call, phonedriver_core::testing::Call::Gesture(_)))
            .count()
    };

    let steps: Vec<Value> = (0..8)
        .map(|i| json!({"tool": "tap", "target": if i % 2 == 0 { "One" } else { "Two" }}))
        .collect();
    c.call(3, "batch", json!({"steps": steps})).await;
    while taps() == 0 {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    c.cancel(3).await;
    let at_cancel = taps();
    c.call(4, "snapshot", json!({"diff": true})).await;
    let (text, others) = c.reply(4).await;
    assert!(
        taps() <= at_cancel + 1 && taps() < 8,
        "{} taps went out, {at_cancel} of them before the cancel",
        taps()
    );
    assert!(
        text.contains("Saved"),
        "the next reply shows what the cancelled batch did: {text}"
    );
    assert!(
        others.is_empty(),
        "a cancelled call is not answered: {others:?}"
    );
}

#[tokio::test]
async fn a_tool_call_cancelled_while_the_human_is_asked_taps_nothing_whatever_they_answer() {
    let fake = Arc::new(phonedriver_core::testing::FakeDevice::new(vec![
        crate::guard_rig::checkout(),
    ]));
    let rig = rig_with(fake.clone()).await;
    let mut c = Lines::open_with(&rig.socket, json!({"elicitation": {}})).await;
    c.call(2, "snapshot", json!({})).await;
    c.reply(2).await;

    c.call(3, "tap", json!({"target": crate::guard_rig::PLACE_ORDER}))
        .await;
    let question = c.asked().await;
    assert_eq!(question["method"], "elicitation/create", "{question}");
    c.cancel(3).await;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    c.send(json!({"jsonrpc": "2.0", "id": question["id"], "result": {"action": "accept", "content": {"choice": "allow"}}}))
        .await;
    c.call(4, "snapshot", json!({})).await;
    let (_, others) = c.reply(4).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let gestures: Vec<_> = fake
        .calls()
        .into_iter()
        .filter(|call| matches!(call, phonedriver_core::testing::Call::Gesture(_)))
        .collect();
    assert!(
        gestures.is_empty(),
        "the held tap went out after the cancel: {gestures:?}"
    );
    assert!(
        others.is_empty(),
        "a cancelled call is not answered: {others:?}"
    );
}

/// A daemon that answers `hello` and nothing else, so a test can see exactly what its client sent: this build's
/// daemon would run the steps, and what these tests are about is the request.
struct Mouth {
    home: tempfile::TempDir,
    socket: PathBuf,
    seen: Arc<std::sync::Mutex<Vec<(String, Value)>>>,
}

/// A daemon whose greeting says it keeps `check_same`, or one older than the step.
async fn mouth(keeps_check_same: bool) -> Mouth {
    let mut greeting = json!({"version": phonedriver::wire::VERSION, "pid": 1});
    if keeps_check_same {
        greeting["check_same"] = json!(true);
    }
    mouth_saying(greeting).await
}

/// A daemon whose greeting says an `act` takes `until_checked`, the state a tap asked to see, or one older than the
/// field.
async fn mouth_until(keeps_until_checked: bool) -> Mouth {
    let mut greeting = json!({"version": phonedriver::wire::VERSION, "pid": 1});
    if keeps_until_checked {
        greeting["until_checked"] = json!(true);
    }
    mouth_saying(greeting).await
}

/// A daemon that answers `hello` with exactly `greeting`, so a test chooses the capabilities it announces, and
/// answers every other method with an error that names it.
async fn mouth_saying(greeting: Value) -> Mouth {
    use interprocess::local_socket::traits::tokio::Listener as _;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let home = tempfile::tempdir().unwrap();
    let socket = test_socket(home.path(), "mouth.sock");
    let listener = socket::listen(&socket).await.unwrap();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok(stream) = listener.accept().await {
            let log = log.clone();
            let greeting = greeting.clone();
            tokio::spawn(async move {
                let (read, mut write) = tokio::io::split(stream);
                let mut lines = tokio::io::BufReader::new(read).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let Ok(request) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    let method = request["method"].as_str().unwrap_or_default().to_string();
                    log.lock()
                        .unwrap()
                        .push((method.clone(), request["params"].clone()));
                    let reply = if method == "hello" {
                        json!({"jsonrpc": "2.0", "id": request["id"], "result": greeting.clone()})
                    } else {
                        json!({"jsonrpc": "2.0", "id": request["id"],
                               "error": {"code": -32603, "message": format!("the spoken daemon got `{method}`")}})
                    };
                    if write
                        .write_all(format!("{reply}\n").as_bytes())
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            });
        }
    });
    Mouth { home, socket, seen }
}

impl Mouth {
    /// The params of every request of `method` this daemon was sent.
    fn got(&self, method: &str) -> Vec<Value> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| m == method)
            .map(|(_, params)| params.clone())
            .collect()
    }
}

/// One `batch` call on an MCP server that talks to `mouth`, and what the caller was told.
async fn spoke_batch(mouth: &Mouth, steps: Value) -> CallToolResult {
    let (client_io, server_io) = tokio::io::duplex(1 << 20);
    let mcp = Mcp::new(Some(mouth.socket.clone()), "mcp-mouth".into())
        .in_folder(mouth.home.path().into());
    tokio::spawn(async move {
        let running = mcp.serve(server_io).await.unwrap();
        let _ = running.waiting().await;
    });
    let heard = Heard::default();
    let client = heard.serve(client_io).await.unwrap();
    let r = client
        .call_tool(
            CallToolRequestParams::new("batch")
                .with_arguments(json!({"steps": steps}).as_object().unwrap().clone()),
        )
        .await
        .unwrap();
    let _ = client.cancel().await;
    r
}

/// One `tap` call on an MCP server that talks to `mouth`, and what the caller was told.
async fn spoke_tap(mouth: &Mouth, args: Value) -> CallToolResult {
    let (client_io, server_io) = tokio::io::duplex(1 << 20);
    let mcp = Mcp::new(Some(mouth.socket.clone()), "mcp-mouth".into())
        .in_folder(mouth.home.path().into());
    tokio::spawn(async move {
        let running = mcp.serve(server_io).await.unwrap();
        let _ = running.waiting().await;
    });
    let heard = Heard::default();
    let client = heard.serve(client_io).await.unwrap();
    let r = client
        .call_tool(
            CallToolRequestParams::new("tap").with_arguments(args.as_object().unwrap().clone()),
        )
        .await
        .unwrap();
    let _ = client.cancel().await;
    r
}

/// `until` is one fact about one control, so the tap reaches the daemon as the same single `act` with `until_checked`
/// beside the action, and a tap that asked for nothing sends no such field at all (plan 2 of the 0.2.5 speed plan).
#[tokio::test]
async fn a_tap_with_until_sends_one_act_asking_for_that_state_and_an_ordinary_tap_sends_none() {
    let mouth = mouth_until(true).await;
    let asked = spoke_tap(
        &mouth,
        json!({"target": "Wi-Fi", "until": {"checked": true}}),
    )
    .await;
    assert_eq!(
        texts(&asked),
        vec!["the spoken daemon got `act`".to_string()]
    );
    let plain = spoke_tap(&mouth, json!({"target": "Bluetooth"})).await;
    assert_eq!(
        texts(&plain),
        vec!["the spoken daemon got `act`".to_string()]
    );
    let sent = mouth.got("act");
    assert_eq!(sent.len(), 2, "one act each, not one per fact: {sent:?}");
    assert_eq!(
        sent[0]["action"],
        json!({"kind": "tap", "target": {"text": "Wi-Fi"}}),
        "the tap is the tap it always was"
    );
    assert_eq!(sent[0]["settle"], json!(true));
    assert_eq!(
        sent[0]["until_checked"],
        json!(true),
        "the state asked for, beside the action"
    );
    assert_eq!(
        sent[1]["action"],
        json!({"kind": "tap", "target": {"text": "Bluetooth"}})
    );
    assert!(
        sent[1].get("until_checked").is_none(),
        "a tap that asked for no state sends no `until_checked`: {}",
        sent[1]
    );
}

/// A daemon older than the field hears no `act` at all: it would have tapped without watching for the state, so the
/// call is refused here and the refusal says how to get the daemon of this build.
#[tokio::test]
async fn a_tap_with_until_taps_nothing_on_a_daemon_older_than_the_field() {
    let mouth = mouth_until(false).await;
    let r = spoke_tap(
        &mouth,
        json!({"target": "Wi-Fi", "until": {"checked": false}}),
    )
    .await;
    let text = texts(&r).join("\n");
    assert_eq!(r.is_error, Some(true), "{text}");
    assert!(
        text.starts_with("the daemon on this connection is older than this client, and reads no `until`, so the tap was not sent"),
        "{text}"
    );
    assert!(text.contains("phonedriver daemon stop"), "{text}");
    assert!(
        mouth.got("act").is_empty(),
        "nothing was tapped: {:?}",
        mouth.seen.lock().unwrap()
    );
}

/// `until` cannot be dropped quietly when the rest of the call asks for something else: a menu path, a second tap, a
/// held finger and a picker are refused before the daemon is even greeted.
#[tokio::test]
async fn until_that_disagrees_with_the_tap_is_refused_before_the_daemon_hears_anything() {
    let mouth = mouth_until(true).await;
    for (args, why) in [
        (
            json!({"target": "Wi-Fi", "until": {"checked": true}, "then": ["More"]}),
            "`then` taps more after it",
        ),
        (
            json!({"target": "Wi-Fi", "until": {"checked": true}, "count": 2}),
            "`count` taps it more than once",
        ),
        (
            json!({"target": "Wi-Fi", "until": {"checked": true}, "long": 800}),
            "`long` holds the finger down instead",
        ),
        (
            json!({"target": "Wi-Fi", "until": {"checked": true}, "select": "19:45"}),
            "`select` picks the row that shows a value",
        ),
    ] {
        let r = spoke_tap(&mouth, args.clone()).await;
        let text = texts(&r).join("\n");
        assert_eq!(r.is_error, Some(true), "{args}: {text}");
        assert!(text.contains(why), "{args}: {text}");
    }
    assert!(
        mouth.seen.lock().unwrap().is_empty(),
        "not even a greeting: {:?}",
        mouth.seen.lock().unwrap()
    );
}

/// A whole flow — read the total, change it, undo, read it again — is one request, and the steps reach the daemon as
/// the wire steps of a batch: the `check` binds the name the `check_same` reads (0.2.5 task 3).
#[tokio::test]
async fn a_check_same_flow_reaches_a_daemon_that_keeps_it_as_one_call() {
    let mouth = mouth(true).await;
    let r = spoke_batch(
        &mouth,
        json!([
            {"tool": "check", "target": "Total", "as": "before"},
            {"tool": "tap", "target": "+"},
            {"tool": "tap", "target": "Undo"},
            {"tool": "check_same", "target": "Total", "from": "before"},
        ]),
    )
    .await;
    assert_eq!(
        texts(&r),
        vec!["the spoken daemon got `batch`".to_string()],
        "the one reply that came back"
    );
    let sent = mouth.got("batch");
    assert_eq!(sent.len(), 1, "one call, not one per step: {sent:?}");
    assert_eq!(
        sent[0]["steps"],
        json!([
            {"kind": "check", "target": {"text": "Total"}, "as": "before"},
            {"kind": "tap", "target": {"text": "+"}},
            {"kind": "tap", "target": {"text": "Undo"}},
            {"kind": "check_same", "target": {"text": "Total"}, "from": "before"},
        ])
    );
}

/// A daemon older than the step hears nothing at all: the batch is refused on this side, and the refusal says why.
#[tokio::test]
async fn a_check_same_flow_goes_nowhere_on_a_daemon_older_than_the_step() {
    let mouth = mouth(false).await;
    let r = spoke_batch(
        &mouth,
        json!([
            {"tool": "check", "target": "Total", "as": "before"},
            {"tool": "tap", "target": "+"},
            {"tool": "tap", "target": "Undo"},
            {"tool": "check_same", "target": "Total", "from": "before"},
        ]),
    )
    .await;
    let text = texts(&r).join("\n");
    assert_eq!(r.is_error, Some(true), "{text}");
    assert!(
        text.starts_with("step 4: the daemon on this connection is older than this client, and keeps no `check_same` step"),
        "{text}"
    );
    assert!(text.contains("phonedriver daemon stop"), "{text}");
    assert!(
        mouth.got("batch").is_empty() && mouth.got("act").is_empty(),
        "nothing was sent: {:?}",
        mouth.seen.lock().unwrap()
    );
}

/// A `check_same` that reads a name the call never binds is refused before the server even greets the daemon.
#[tokio::test]
async fn a_check_same_that_reads_no_bound_value_never_reaches_the_daemon() {
    let mouth = mouth(true).await;
    let r = spoke_batch(
        &mouth,
        json!([{"tool": "check_same", "target": "Total", "from": "before"}]),
    )
    .await;
    let text = texts(&r).join("\n");
    assert_eq!(r.is_error, Some(true), "{text}");
    assert!(
        text.starts_with(
            "step 1: `from` \"before\" names no earlier `check` of this batch with `as`"
        ),
        "{text}"
    );
    assert!(
        mouth.seen.lock().unwrap().is_empty(),
        "not even a greeting: {:?}",
        mouth.seen.lock().unwrap()
    );
}

/// The call the step exists for, against this build's daemon: read the total, change it, undo the change, and hold
/// the total to what it was, one request and one reply (0.2.5 task 3).
#[tokio::test]
async fn a_batch_captures_a_total_changes_it_undoes_it_and_holds_it_in_one_call() {
    let trees = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::from([
        tree(&["Total: 12", "Plus", "Undo"]),
        tree(&["Total: 10", "Plus", "Undo"]),
    ])));
    let fake = Arc::new(phonedriver_core::testing::FakeDevice::new(vec![tree(&[
        "Total: 10",
        "Plus",
        "Undo",
    ])]));
    let next = trees.clone();
    fake.on_gesture(move |_| next.lock().unwrap().pop_front().map(|t| vec![t]));
    let rig = rig_with(fake.clone()).await;
    let r = rig
        .call(
            "batch",
            json!({"steps": [
                {"tool": "check", "target": "Total", "as": "before"},
                {"tool": "tap", "target": "Plus"},
                {"tool": "tap", "target": "Undo"},
                {"tool": "check_same", "target": "Total", "from": "before"},
            ]}),
        )
        .await;
    assert_ne!(r.is_error, Some(true), "{:?}", texts(&r));
    let text = texts(&r).join("\n");
    assert!(text.starts_with("ok 4 steps"), "{text}");
    assert!(text.contains("\n1. \"Total\" = \"10\" · before"), "{text}");
    assert!(
        text.contains("\n4. \"Total\" = \"10\" · the same as step 1 read"),
        "{text}"
    );
    assert!(
        fake.calls()
            .iter()
            .filter(|call| matches!(call, phonedriver_core::testing::Call::Gesture(_)))
            .count()
            == 2,
        "{:?}",
        fake.calls()
    );
}

/// The other answer: the value is not the one the call read, and the batch stops there, saying what it shows.
#[tokio::test]
async fn a_batch_that_undoes_to_another_total_fails_at_the_check_same_step() {
    let trees = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::from([
        tree(&["Total: 12", "Plus", "Undo"]),
        tree(&["Total: 11", "Plus", "Undo"]),
    ])));
    let fake = Arc::new(phonedriver_core::testing::FakeDevice::new(vec![tree(&[
        "Total: 10",
        "Plus",
        "Undo",
    ])]));
    let next = trees.clone();
    fake.on_gesture(move |_| next.lock().unwrap().pop_front().map(|t| vec![t]));
    let rig = rig_with(fake.clone()).await;
    let r = rig
        .call(
            "batch",
            json!({"steps": [
                {"tool": "check", "target": "Total", "as": "before"},
                {"tool": "tap", "target": "Plus"},
                {"tool": "tap", "target": "Undo"},
                {"tool": "check_same", "target": "Total", "from": "before"},
            ]}),
        )
        .await;
    assert_eq!(r.is_error, Some(true), "{:?}", texts(&r));
    let text = texts(&r).join("\n");
    assert!(
        text.starts_with("step 4 of 4 failed: \"Total\" shows \"11\", not \"10\""),
        "{text}"
    );
    assert!(text.contains("\n3. tapped @e3 \"Undo\""), "{text}");
}
