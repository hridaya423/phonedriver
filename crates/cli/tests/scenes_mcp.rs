use crate::replay::login;
use crate::scenes::{Log, Phones, chat, the_chat, wait, write};

use std::path::{Path, PathBuf};
use std::sync::Arc;

use phonedriver::daemon::policy::Policy;
use phonedriver::daemon::trace::TraceOptions;
use phonedriver::daemon::{Config, Daemon, DeviceSource};
use phonedriver_core::scope::AppScope;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

struct Served {
    home: tempfile::TempDir,
    socket: PathBuf,
}

async fn served(source: Arc<dyn DeviceSource>, policy: Policy, scope: Option<&str>) -> Served {
    let home = tempfile::tempdir().unwrap();
    let daemon = Daemon::start(
        source,
        Config {
            home: home.path().to_path_buf(),
        },
        TraceOptions::default(),
        Vec::new(),
        policy,
        scope.map(|s| AppScope::parse(s).unwrap().unwrap()),
    );
    let socket = if cfg!(windows) {
        PathBuf::from(format!(
            r"\\.\pipe\phonedriver-test-{}-{}-scenes-mcp",
            std::process::id(),
            home.path().file_name().unwrap().to_string_lossy()
        ))
    } else {
        home.path().join("run").join("d.sock")
    };
    let listener = phonedriver::daemon::socket::listen(&socket).await.unwrap();
    tokio::spawn(daemon.serve_on(listener));
    Served { home, socket }
}

async fn chat_served() -> (Served, Log) {
    let (alice, bob, log) = chat();
    let s = served(
        Arc::new(Phones(vec![("fake:1", alice), ("fake:2", bob)])),
        Policy::default(),
        None,
    )
    .await;
    (s, log)
}

struct Server {
    to: tokio::process::ChildStdin,
    from: tokio::io::Lines<tokio::io::BufReader<tokio::process::ChildStdout>>,
    id: u64,
    _child: tokio::process::Child,
}

impl Server {
    async fn start(s: &Served, args: &[&str], env: &[(&str, &str)]) -> Server {
        let mut command = tokio::process::Command::new(assert_cmd::cargo::cargo_bin("phonedriver"));
        command
            .args(args)
            .arg("mcp")
            .current_dir(s.home.path())
            .env("PHONEDRIVER_HOME", s.home.path())
            .env("PHONEDRIVER_SOCKET", &s.socket)
            .env_remove("PHONEDRIVER_SESSION")
            .env_remove("PHONEDRIVER_DEVICE")
            .env_remove("PHONEDRIVER_SECRET")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true);
        for (k, v) in env {
            command.env(k, v);
        }
        let mut child = command.spawn().unwrap();
        let mut server = Server {
            to: child.stdin.take().unwrap(),
            from: tokio::io::BufReader::new(child.stdout.take().unwrap()).lines(),
            id: 1,
            _child: child,
        };
        server
            .send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}}))
            .await;
        server.until(1).await;
        server
            .send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await;
        server
    }

    async fn send(&mut self, message: Value) {
        self.to
            .write_all(format!("{message}\n").as_bytes())
            .await
            .unwrap();
        self.to.flush().await.unwrap();
    }

    async fn until(&mut self, id: u64) -> Value {
        tokio::time::timeout(std::time::Duration::from_secs(60), async {
            while let Some(line) = self.from.next_line().await.unwrap() {
                let v: Value = serde_json::from_str(&line).unwrap();
                if v["id"] == id {
                    return v;
                }
            }
            panic!("the server closed its output");
        })
        .await
        .expect("the server did not answer")
    }

    async fn call(&mut self, tool: &str, arguments: Value) -> (bool, String) {
        self.id += 1;
        let id = self.id;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": tool, "arguments": arguments}}))
            .await;
        let answer = self.until(id).await;
        let said: Vec<&str> = answer["result"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| c["text"].as_str())
            .collect();
        (
            answer["result"]["isError"] != true && answer["error"].is_null(),
            said.join("\n"),
        )
    }
}

fn the_two() -> Value {
    json!({"alice": "fake:1", "bob": "fake:2"})
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scene_replays_through_mcp_each_step_on_its_persons_phone_in_the_files_order() {
    let (s, log) = chat_served().await;
    let file = write(s.home.path(), "chat.steps", &the_chat());
    let mut mcp = Server::start(&s, &[], &[]).await;
    let (ok, said) = mcp
        .call("replay", json!({"file": file, "as": the_two()}))
        .await;
    assert!(ok, "{said}");
    assert_eq!(
        *log.lock().unwrap(),
        ["alice Send", "bob see you at 6", "alice Chat"],
        "{said}"
    );
    assert!(
        said.starts_with("replayed 4 steps on 2 devices in "),
        "{said}"
    );
    assert!(said.contains("\n2. bob    "), "{said}");
    assert!(said.contains("\nscreen now (alice):\n"), "{said}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scene_through_mcp_is_refused_before_its_first_step_in_the_same_words_as_the_command_line()
 {
    let (s, log) = chat_served().await;
    let file = write(s.home.path(), "chat.steps", &the_chat());
    let mut nameless = the_chat();
    nameless[2].as_object_mut().unwrap().remove("as");
    let gap = write(s.home.path(), "gap.steps", &nameless);
    let plain: Vec<Value> = the_chat()
        .into_iter()
        .map(|mut s| {
            s.as_object_mut().unwrap().remove("as");
            s
        })
        .collect();
    let plain = write(s.home.path(), "plain.steps", &plain);
    let cases: Vec<(Value, &str)> = vec![
        (
            json!({"file": file}),
            "is a scene of alice and bob: run it with `replay` with `file",
        ),
        (
            json!({"file": file, "as": {"alice": "fake:1"}}),
            "has steps for bob and no `as` gives it a device",
        ),
        (
            json!({"file": file, "as": {"alice": "fake:1", "bob": "fake:1"}}),
            "alice and bob are both on fake:1",
        ),
        (
            json!({"file": file, "as": {"alice": "fake:1", "bob": "fake:9"}}),
            "bob=fake:9",
        ),
        (
            json!({"file": file, "as": {"alice": "fake:1", "bob": "fake:2", "carol": "fake:3"}}),
            "has no step for carol",
        ),
        (
            json!({"file": plain, "as": the_two()}),
            "names nobody, so `as` binds no one",
        ),
        (
            json!({"file": file, "as": the_two(), "device": "fake:1"}),
            "leave out `device`",
        ),
        (json!({"file": gap, "as": the_two()}), "line 3 of"),
        (
            json!({"file": file, "as": {"a b": "fake:1", "bob": "fake:2"}}),
            "\"a b\" is not a name",
        ),
    ];
    let mut mcp = Server::start(&s, &[], &[]).await;
    for (args, says) in cases {
        let (ok, said) = mcp.call("replay", args.clone()).await;
        assert!(!ok, "{args}: {said}");
        assert!(said.contains(says), "{args} should say {says:?}: {said}");
        assert!(!said.contains("--as"), "{args}: {said}");
        assert!(log.lock().unwrap().is_empty(), "{args} ran a step: {said}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_is_not_there_is_not_answered_with_a_hint_to_pass_device() {
    let (s, _log) = chat_served().await;
    let file = write(s.home.path(), "chat.steps", &the_chat());
    let mut mcp = Server::start(&s, &[], &[]).await;
    let (ok, said) = mcp
        .call(
            "replay",
            json!({"file": file, "as": {"alice": "fake:1", "bob": "fake:9"}}),
        )
        .await;
    assert!(!ok, "{said}");
    let hint = said.split("hint: ").nth(1).unwrap_or_default();
    assert!(!hint.contains("Pass `device`"), "{said}");
    assert!(!hint.contains("PHONEDRIVER_DEVICE"), "{said}");
    assert!(hint.contains("`as`") && hint.contains("fake:2"), "{said}");
    assert!(!said.contains("--as"), "{said}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_scene_names_the_person_and_the_phone_and_the_hint_is_in_tool_words() {
    let (s, log) = chat_served().await;
    let mut steps = the_chat();
    steps[1] = wait("bob", "{{msg:see you at 7}}");
    let file = write(s.home.path(), "chat.steps", &steps);
    let mut mcp = Server::start(&s, &[], &[]).await;
    let (ok, said) = mcp
        .call(
            "replay",
            json!({"file": file, "as": the_two(), "vars": {"msg": "lunch at 7"}}),
        )
        .await;
    assert!(!ok, "{said}");
    assert!(
        said.contains("step 2 of 4 (bob: wait \"lunch at 7\") failed on fake:2"),
        "{said}"
    );
    assert!(said.contains("1. alice  tapped"), "{said}");
    let hint = said.lines().find(|l| l.starts_with("hint:")).unwrap();
    assert!(
        hint.contains(&format!(
            "`replay` with `file` {file}, `as` {{\"alice\":\"fake:1\",\"bob\":\"fake:2\"}} and `from` 3"
        )),
        "{hint}"
    );
    assert!(
        !hint.contains("phonedriver") && !hint.contains("lunch"),
        "{hint}"
    );
    assert_eq!(*log.lock().unwrap(), ["alice Send"]);
    let (ok, said) = mcp
        .call("replay", json!({"file": file, "as": the_two(), "from": 3}))
        .await;
    assert!(ok, "{said}");
    assert!(said.starts_with("replayed 2 steps on 2 devices"), "{said}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_guard_holds_a_tap_that_spends_money_on_the_second_phone_through_mcp() {
    let (s, log) = chat_served().await;
    let file = write(
        s.home.path(),
        "buy.steps",
        &[
            crate::scenes::tap("alice", "Send"),
            wait("bob", "Place order"),
            crate::scenes::tap("bob", "Place order"),
        ],
    );
    let mut mcp = Server::start(&s, &[], &[]).await;
    let (ok, said) = mcp
        .call("replay", json!({"file": file, "as": the_two()}))
        .await;
    assert!(!ok, "{said}");
    assert!(
        said.contains("step 3 of 3 (bob: tap \"Place order\")"),
        "{said}"
    );
    assert_eq!(*log.lock().unwrap(), ["alice Send"], "{said}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_secret_is_read_from_the_servers_environment_and_reaches_no_reply_or_file() {
    let (alice, alice_form) = login();
    let (bob, bob_form) = login();
    let s = served(
        Arc::new(Phones(vec![("fake:1", alice), ("fake:2", bob)])),
        Policy::default(),
        None,
    )
    .await;
    let set = |who: &str, var: &str| {
        json!({"as": who, "method": "act", "params": {"action": {"kind": "set", "fields": [
            {"field": {"text": "Password"}, "secret": true, "secret_env": var},
        ]}}})
    };
    let file = write(
        s.home.path(),
        "login.steps",
        &[
            set("alice", "PHONEDRIVER_SECRET_1"),
            set("bob", "PHONEDRIVER_SECRET_2"),
        ],
    );
    let args = json!({"file": file, "as": the_two()});
    let mut missing = Server::start(&s, &[], &[("PHONEDRIVER_SECRET_1", "alice-pass-1")]).await;
    let (ok, said) = missing.call("replay", args.clone()).await;
    assert!(!ok, "{said}");
    assert!(
        said.contains("no step ran") && said.contains("PHONEDRIVER_SECRET_2 is not set"),
        "{said}"
    );
    assert!(!said.contains("alice-pass-1"), "{said}");
    assert_eq!(alice_form.lock().unwrap().password, "");

    let mut both = Server::start(
        &s,
        &[],
        &[
            ("PHONEDRIVER_SECRET_1", "alice-pass-1"),
            ("PHONEDRIVER_SECRET_2", "bob-pass-2"),
        ],
    )
    .await;
    let (ok, said) = both.call("replay", args).await;
    assert!(ok, "{said}");
    assert!(
        !said.contains("alice-pass-1") && !said.contains("bob-pass-2"),
        "{said}"
    );
    assert_eq!(alice_form.lock().unwrap().password, "alice-pass-1");
    assert_eq!(bob_form.lock().unwrap().password, "bob-pass-2");
    let all = everything_under(s.home.path());
    assert!(
        !all.contains("alice-pass-1") && !all.contains("bob-pass-2"),
        "a secret reached a file under the home"
    );
}

fn everything_under(dir: &Path) -> String {
    let mut all = String::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            all.push_str(&everything_under(&path));
        } else if let Ok(text) = std::fs::read(&path) {
            all.push_str(&String::from_utf8_lossy(&text));
        }
    }
    all
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_scoped_to_one_device_cannot_bind_a_scene() {
    let (s, log) = chat_served().await;
    let file = write(s.home.path(), "chat.steps", &the_chat());
    let args = json!({"file": file, "as": the_two()});
    let mut flagged = Server::start(&s, &["--device", "fake:1"], &[]).await;
    let (ok, said) = flagged.call("replay", args.clone()).await;
    assert!(!ok, "{said}");
    assert!(
        said.contains("this server is scoped to fake:1") && said.contains("a scene drives several"),
        "{said}"
    );
    let mut env = Server::start(&s, &[], &[("PHONEDRIVER_DEVICE", "fake:2")]).await;
    let (ok, said) = env.call("replay", args).await;
    assert!(
        !ok && said.contains("this server is scoped to fake:2"),
        "{said}"
    );
    assert!(log.lock().unwrap().is_empty(), "a step ran");
    let one = write(
        s.home.path(),
        "one.steps",
        &[
            json!({"method": "wait", "params": {"condition": {"appears": {"text": "Chat"}}, "timeout_ms": 500}}),
        ],
    );
    let (ok, said) = flagged.call("replay", json!({"file": one})).await;
    assert!(
        ok,
        "a one-device replay on a scoped server is as before: {said}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_device_list_and_the_app_scope_hold_for_each_binding() {
    let (alice, bob, log) = chat();
    let source = || {
        Arc::new(Phones(vec![
            ("fake:1", alice.clone()),
            ("fake:2", bob.clone()),
        ]))
    };
    let hidden = served(source(), Policy::new("", "fake:2", None), None).await;
    let file = write(hidden.home.path(), "chat.steps", &the_chat());
    let mut mcp = Server::start(&hidden, &[], &[]).await;
    let (ok, said) = mcp
        .call("replay", json!({"file": file, "as": the_two()}))
        .await;
    assert!(!ok && said.contains("bob=fake:2"), "{said}");
    assert!(log.lock().unwrap().is_empty(), "{said}");

    let fenced = served(source(), Policy::default(), Some("com.other")).await;
    let mut mcp = Server::start(&fenced, &[], &[]).await;
    let (ok, said) = mcp
        .call("replay", json!({"file": file, "as": the_two()}))
        .await;
    assert!(!ok, "{said}");
    assert!(
        said.contains("step 1 of 4 (alice: tap \"Send\") failed on fake:1")
            && said.contains("outside"),
        "{said}"
    );
    assert!(log.lock().unwrap().is_empty(), "{said}");

    let open = served(source(), Policy::default(), Some("com.example")).await;
    let mut mcp = Server::start(&open, &[], &[]).await;
    let (ok, said) = mcp
        .call("replay", json!({"file": file, "as": the_two()}))
        .await;
    assert!(ok, "{said}");
}

#[tokio::test(flavor = "multi_thread")]
async fn save_with_as_through_mcp_writes_one_scene_and_names_the_replay_in_tool_words() {
    let (s, log) = chat_served().await;
    let mut mcp = Server::start(&s, &[], &[]).await;
    for (device, tool, args) in [
        ("fake:1", "snapshot", json!({})),
        ("fake:2", "snapshot", json!({})),
        ("fake:1", "tap", json!({"target": "Send"})),
        ("fake:2", "wait", json!({"condition": "see you at 6"})),
        ("fake:1", "tap", json!({"target": "Chat"})),
    ] {
        let mut args = args;
        args["device"] = json!(device);
        let (ok, said) = mcp.call(tool, args).await;
        assert!(ok, "{tool} on {device}: {said}");
    }
    let file = "chat.steps";
    let (ok, said) = mcp
        .call(
            "replay",
            json!({"file": file, "save": true, "as": {"alice": "fake:1"}}),
        )
        .await;
    assert!(!ok && said.contains("two or more devices"), "{said}");
    assert!(!said.contains("--"), "{said}");
    let (ok, said) = mcp
        .call(
            "replay",
            json!({"file": file, "save": true, "as": the_two()}),
        )
        .await;
    assert!(ok, "{said}");
    assert!(said.contains("1. alice: tap \"Send\""), "{said}");
    assert!(
        said.contains("replay the scene with `replay` with `file") && !said.contains("phonedriver"),
        "{said}"
    );
    let text = std::fs::read_to_string(s.home.path().join(file)).unwrap();
    let who: Vec<String> = text
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["as"].to_string())
        .collect();
    assert_eq!(who, ["\"alice\"", "\"bob\"", "\"alice\""], "{text}");
    log.lock().unwrap().clear();
    let (ok, said) = mcp
        .call("replay", json!({"file": file, "as": the_two()}))
        .await;
    assert!(ok, "{said}");
    assert_eq!(*log.lock().unwrap(), ["alice Send", "alice Chat"], "{said}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_tool_list_does_not_show_as_and_still_takes_it() {
    let (s, _) = chat_served().await;
    let mut mcp = Server::start(&s, &[], &[]).await;
    mcp.send(json!({"jsonrpc": "2.0", "id": 900, "method": "tools/list"}))
        .await;
    let list = mcp.until(900).await;
    let replay = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "replay")
        .unwrap();
    assert!(
        !replay["inputSchema"]["properties"]
            .as_object()
            .unwrap()
            .contains_key("as")
    );
}
