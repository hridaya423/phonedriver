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
