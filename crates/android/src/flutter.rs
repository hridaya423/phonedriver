//! Source Sight on Android (decision D333): where a Flutter debug build's own code made each widget on screen, read
//! from the app's Dart VM service. The service listens on the device's loopback and is reached through adb's `tcp:`
//! stream, so no port opens on this machine and no forward is left behind. Its auth code is read from the app's log,
//! used only in the WebSocket path, and never put in an error.

use std::time::Duration;

use phonedriver_core::device::{AppId, Result};
use phonedriver_core::error::Error;
use phonedriver_core::sight::{Made, Sight};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;

use crate::adb::Adb;
use crate::device::package_name;
use crate::devtools::{message, send, upgrade, upgrade_to};

const GROUP: &str = "phonedriver-sight";
const SERVICE_LINE: &str = "Dart VM service is listening on http://127.0.0.1:";
const TREE: &str = "ext.flutter.inspector.getRootWidgetTree";

/// The VM service the app's log names. Its path holds the auth code, so it has no `Debug`.
struct Service {
    port: u16,
    ws_path: String,
}

fn service_of(log: &str) -> Option<Service> {
    let line = log.lines().rev().find(|l| l.contains(SERVICE_LINE))?;
    let rest = &line[line.find(SERVICE_LINE)? + SERVICE_LINE.len()..];
    let (port, path) = rest.trim().split_once('/')?;
    let code = path.trim_end_matches('/');
    let fine = !code.is_empty()
        && code
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '=' | '-' | '_'));
    if !fine {
        return None;
    }
    Some(Service {
        port: port.parse().ok()?,
        ws_path: format!("/{code}/ws"),
    })
}

fn refused(detail: String) -> Error {
    Error::Refused { detail }
}

/// The app processes (`serial app pid`) whose log named no Dart VM service and no React Native library and that no
/// Metro listed: their next source read goes straight to the APK and the Compose reader, skipping the Metro probe,
/// which cost about 300 ms on win-pc (decision D873). A Flutter engine an app starts later still shows in its log.
fn plain() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static PLAIN: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    PLAIN.get_or_init(Default::default)
}

/// Keeps `process` (`serial app pid`) in place of the app's earlier process on that device.
fn keep(plain: &mut std::collections::HashSet<String>, process: String) {
    if let Some((app, _)) = process.rsplit_once(' ') {
        plain.retain(|p| p.rsplit_once(' ').is_none_or(|(a, _)| a != app));
    }
    plain.insert(process);
}

fn pid_of(log: &str) -> Option<&str> {
    let pid = log.lines().next()?.strip_prefix("pid ")?.trim();
    (!pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit())).then_some(pid)
}

fn no_inspector(app: &str) -> Error {
    refused(format!(
        "{app} gives no source lines: its Dart VM service has no widget inspector, as in a profile or release build. A debug build gives them (`flutter run --debug`)"
    ))
}

fn unreachable(app: &str) -> Error {
    Error::Transport {
        detail: format!(
            "{app}'s Dart VM service did not answer; start the app again (`flutter run --debug`)"
        ),
    }
}

/// Where the app in front's own code made what it shows now.
pub async fn sight(adb: &Adb, serial: &str, app: &AppId) -> Result<Sight> {
    package_name(app)?;
    let name = &app.0;
    let log = adb
        .shell(
            serial,
            &format!(
                "p=$(pidof {name}); echo \"pid ${{p%% *}}\"; [ -n \"$p\" ] && logcat -d -v raw --pid=${{p%% *}} -s flutter:I nativeloader:D"
            ),
        )
        .await?
        .stdout_text();
    let Some(service) = service_of(&log) else {
        // Seen on the API 37 emulator: the platform logs `nativeloader: Load …/libreactnative.so` at a React Native
        // app's start, bundled or dev.
        let known = log.contains("/libreactnative.so");
        let process = pid_of(&log).map(|pid| format!("{serial} {name} {pid}"));
        let seen = !known
            && process
                .as_ref()
                .is_some_and(|p| plain().lock().is_ok_and(|k| k.contains(p)));
        if !seen {
            if let Some(sight) = crate::react_native::sight(adb, serial, app, known).await? {
                return Ok(sight);
            }
            if let (Some(process), Ok(mut k)) = (process, plain().lock()) {
                keep(&mut k, process);
            }
        }
        return crate::native::sight(adb, serial, app).await;
    };
    let mut s = adb
        .open_tcp(serial, service.port)
        .await
        .map_err(|_| unreachable(name))?;
    read(&mut s, &service.ws_path, name).await
}

struct Rpc<'a, S> {
    s: &'a mut S,
    next: u64,
    app: &'a str,
}

/// The stack a reply is parsed on. Observed on the API 37 emulator: the Flutter testbed's widget tree nests deeper
/// than serde_json's default limit of 128 levels, and parsing or dropping it recursively on a runtime worker's stack
/// could overflow it.
const PARSE_STACK: usize = 64 << 20;

/// One reply: its id, whether it is an error, and what `keep` made of its result. Parsed, kept and dropped on a thread
/// with `PARSE_STACK`, so only `keep`'s answer comes back.
async fn decode<T: Send + 'static>(
    text: String,
    keep: impl FnOnce(Value) -> T + Send + 'static,
) -> Option<(Option<u64>, bool, Option<T>)> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .stack_size(PARSE_STACK)
        .spawn(move || {
            let mut de = serde_json::Deserializer::from_str(&text);
            de.disable_recursion_limit();
            let parsed = serde::Deserialize::deserialize(&mut de)
                .ok()
                .map(|mut reply: Value| {
                    let id = reply["id"].as_str().and_then(|id| id.parse::<u64>().ok());
                    let error = reply.get("error").is_some();
                    let kept = (id.is_some() && !error).then(|| keep(reply["result"].take()));
                    (id, error, kept)
                });
            let _ = tx.send(parsed);
        })
        .ok()?;
    rx.await.ok().flatten()
}

impl<S: AsyncRead + AsyncWrite + Unpin> Rpc<'_, S> {
    async fn many<T: Send + 'static>(
        &mut self,
        method: &str,
        params: Vec<Value>,
        keep: impl Fn(Value) -> T + Clone + Send + 'static,
    ) -> Result<Vec<T>> {
        let first = self.next;
        for p in &params {
            self.next += 1;
            send(
                self.s,
                &json!({"jsonrpc": "2.0", "id": self.next.to_string(), "method": method, "params": p}),
            )
            .await
            .map_err(|_| unreachable(self.app))?;
        }
        let mut out: Vec<Option<T>> = std::iter::repeat_with(|| None).take(params.len()).collect();
        let mut left = params.len();
        while left > 0 {
            let text = message(self.s).await.map_err(|_| unreachable(self.app))?;
            let (id, error, kept) = decode(text, keep.clone())
                .await
                .ok_or_else(|| unreachable(self.app))?;
            let Some(slot) = id
                .and_then(|n| n.checked_sub(first + 1))
                .map(|i| i as usize)
            else {
                continue;
            };
            if slot >= out.len() {
                continue;
            }
            if error {
                return Err(Error::Transport {
                    detail: format!(
                        "{}'s Dart VM service refused `{method}`; start the app again (`flutter run --debug`)",
                        self.app
                    ),
                });
            }
            out[slot] = kept;
            left -= 1;
        }
        Ok(out.into_iter().flatten().collect())
    }

    async fn one(&mut self, method: &str, params: Value) -> Result<Value> {
        Ok(self
            .many(method, vec![params], |v| v)
            .await?
            .pop()
            .unwrap_or_default())
    }
}

/// How a hot reload ended (decision D1136).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reload {
    Done,
    /// Nothing there can reload the app, so a build is the way to the change.
    Unavailable(String),
    /// The reload was tried and refused, as for a change that does not compile.
    Refused(String),
}

/// A `flutter run`'s VM service on this machine. Its path holds the auth code, so it has no `Debug`.
pub struct VmService {
    address: &'static str,
    port: u16,
    ws_path: String,
}

impl VmService {
    /// The address `flutter run` prints (`http://127.0.0.1:<port>/<code>=/`) or writes with `--vmservice-out-file`
    /// (`ws://127.0.0.1:<port>/<code>=/ws`). Only an address on this machine is taken.
    pub fn parse(text: &str) -> Option<VmService> {
        let text = text.trim();
        let rest = text
            .strip_prefix("http://")
            .or_else(|| text.strip_prefix("ws://"))?;
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let (host, port) = authority.rsplit_once(':')?;
        let address = match host {
            "127.0.0.1" | "localhost" => "127.0.0.1",
            "[::1]" => "::1",
            _ => return None,
        };
        let path = path.trim_end_matches('/');
        let code = match path.strip_suffix("ws") {
            Some(before) if before.is_empty() || before.ends_with('/') => {
                before.trim_end_matches('/')
            }
            _ => path,
        };
        if !code
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '=' | '-' | '_'))
        {
            return None;
        }
        let ws_path = match code {
            "" => "/ws".to_string(),
            code => format!("/{code}/ws"),
        };
        Some(VmService {
            address,
            port: port.parse().ok()?,
            ws_path,
        })
    }
}

/// Seen on Windows: a connection to a loopback port nobody listens on is retried for about 2 s before it fails.
const VM_CONNECT_WAIT: Duration = Duration::from_secs(3);
/// How long registrations still on their way after `getVM`'s answer are waited for.
const REGISTRATION_WAIT: Duration = Duration::from_millis(500);
const ANSWER_WAIT: Duration = Duration::from_secs(10);
/// A reload compiles what changed; a large change on a slow machine takes tens of seconds.
const RELOAD_WAIT: Duration = Duration::from_secs(120);

/// Whether a `flutter run` is attached at `vm` to reload through.
pub async fn attached(vm: &VmService) -> Reload {
    connected(vm, false).await
}

/// Asks the `flutter run` attached at `vm` to hot reload: it compiles what changed, sends it to the app and
/// reassembles it, keeping the app's state. Without it nothing compiles the change, so that is `Unavailable`.
pub async fn hot_reload(vm: &VmService) -> Reload {
    connected(vm, true).await
}

async fn connected(vm: &VmService, reload: bool) -> Reload {
    let connect = TcpStream::connect((vm.address, vm.port));
    let Ok(Ok(mut s)) = tokio::time::timeout(VM_CONNECT_WAIT, connect).await else {
        return Reload::Unavailable(
            "nothing answers at the VM service: is `flutter run` still running?".into(),
        );
    };
    let host = match vm.address {
        "::1" => format!("[::1]:{}", vm.port),
        addr => format!("{addr}:{}", vm.port),
    };
    reload_over(&mut s, &vm.ws_path, &host, reload).await
}

/// Reads until the answer to call `id`, keeping the method a `reloadSources` registration names on the way.
async fn answer<S: AsyncRead + Unpin>(
    s: &mut S,
    id: &str,
    method: &mut Option<String>,
) -> Option<Value> {
    loop {
        let reply: Value = serde_json::from_str(&message(s).await.ok()?).ok()?;
        registered(&reply, method);
        if reply["id"] == id {
            return Some(reply);
        }
    }
}

fn registered(message: &Value, method: &mut Option<String>) {
    let event = &message["params"]["event"];
    if event["kind"] == "ServiceRegistered"
        && event["service"] == "reloadSources"
        && let Some(name) = event["method"].as_str()
    {
        *method = Some(name.to_string());
    }
}

async fn reload_over<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut S,
    ws_path: &str,
    host: &str,
    reload: bool,
) -> Reload {
    let gone = || Reload::Unavailable("the VM service closed the connection".into());
    let found = tokio::time::timeout(ANSWER_WAIT, async {
        if upgrade_to(s, ws_path, host, None).await.is_err() {
            return Err(Reload::Unavailable(
                "the VM service refused the connection: use the address `flutter run` printed last"
                    .into(),
            ));
        }
        let mut method = None;
        let call =
            async |s: &mut S, id: &str, name: &str, params: Value, method: &mut Option<String>| {
                send(
                    s,
                    &json!({"jsonrpc": "2.0", "id": id, "method": name, "params": params}),
                )
                .await
                .ok()?;
                answer(s, id, method).await
            };
        call(
            s,
            "1",
            "streamListen",
            json!({"streamId": "Service"}),
            &mut method,
        )
        .await
        .ok_or_else(gone)?;
        let vm = call(s, "2", "getVM", json!({}), &mut method)
            .await
            .ok_or_else(gone)?;
        if method.is_none() {
            let _ = tokio::time::timeout(REGISTRATION_WAIT, async {
                while method.is_none() {
                    let Ok(text) = message(s).await else { break };
                    if let Ok(m) = serde_json::from_str(&text) {
                        registered(&m, &mut method);
                    }
                }
            })
            .await;
        }
        let method = method.ok_or_else(|| {
            Reload::Unavailable(
                "no `flutter run` is attached to this VM service, so nothing compiles the change"
                    .into(),
            )
        })?;
        let isolates = vm["result"]["isolates"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let isolate = isolates
            .iter()
            .find(|i| i["name"] == "main")
            .or_else(|| isolates.first())
            .and_then(|i| i["id"].as_str())
            .ok_or_else(|| Reload::Unavailable("the VM service lists no running isolate".into()))?
            .to_string();
        Ok((method, isolate))
    })
    .await;
    let (method, isolate) = match found {
        Ok(Ok(found)) => found,
        Ok(Err(why)) => return why,
        Err(_) => return Reload::Unavailable("the VM service did not answer".into()),
    };
    if !reload {
        return Reload::Done;
    }
    let call = json!({"jsonrpc": "2.0", "id": "3", "method": method, "params": {"isolateId": isolate, "force": false, "pause": false}});
    if send(s, &call).await.is_err() {
        return gone();
    }
    match tokio::time::timeout(RELOAD_WAIT, answer(s, "3", &mut None)).await {
        Err(_) => Reload::Refused(format!(
            "`flutter run` did not finish the reload in {} s",
            RELOAD_WAIT.as_secs()
        )),
        Ok(None) => gone(),
        Ok(Some(reply)) if reply.get("error").is_none() => Reload::Done,
        // Seen with Flutter 3.50.1: a change that does not compile comes back as an error with an empty message.
        Ok(Some(reply)) => match reply["error"]["message"].as_str() {
            Some(why) if !why.is_empty() => {
                Reload::Refused(format!("`flutter run` said {why:?}; its terminal says why"))
            }
            _ => Reload::Refused(
                "`flutter run` could not reload the change; its terminal says why".into(),
            ),
        },
    }
}

/// A `file:` URI as a path with `/` between folders: `file:///C:/app/lib/main.dart` is `C:/app/lib/main.dart`.
fn path_of(uri: &str) -> Option<String> {
    let raw = uri.strip_prefix("file://")?;
    let mut bytes = Vec::with_capacity(raw.len());
    let mut it = raw.bytes();
    while let Some(b) = it.next() {
        if b == b'%' {
            let hex = [it.next()?, it.next()?];
            bytes.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            bytes.push(b);
        }
    }
    let path = String::from_utf8(bytes).ok()?;
    let drive = path.len() > 2 && path.as_bytes()[2] == b':' && path.starts_with('/');
    Some(if drive { path[1..].to_string() } else { path })
}

/// The package root: the folder whose `lib/` holds the root library.
fn root_of(root_lib: &str, resolved: &str) -> Option<String> {
    let file = path_of(resolved)?;
    let inside = root_lib
        .strip_prefix("package:")
        .and_then(|p| p.split_once('/'))
        .map(|(_, path)| format!("/lib/{path}"));
    match inside {
        Some(tail) => file.strip_suffix(&tail).map(str::to_string),
        None => file.rfind("/lib/").map(|at| file[..at].to_string()),
    }
}

/// The widgets in `tree` that files under `root` made, in order, with the inspector's ids of their `Semantics`.
fn made_under(tree: &Value, root: &str) -> (Vec<Made>, Vec<(usize, String)>) {
    let prefix = format!("{}/", root.trim_end_matches('/'));
    let mut made = Vec::new();
    let mut semantics = Vec::new();
    let mut stack = vec![(tree, None)];
    while let Some((node, parent)) = stack.pop() {
        let at = &node["creationLocation"];
        let file = at["file"]
            .as_str()
            .and_then(path_of)
            .and_then(|f| f.strip_prefix(&prefix).map(str::to_string));
        let mut kept = parent;
        if let (Some(file), Some(line)) = (file, at["line"].as_u64()) {
            let widget = node["widgetRuntimeType"]
                .as_str()
                .or_else(|| node["description"].as_str())
                .unwrap_or_default();
            let widget = widget.split("-[").next().unwrap_or(widget).to_string();
            if widget == "Semantics"
                && let Some(id) = node["valueId"].as_str()
            {
                semantics.push((made.len(), id.to_string()));
            }
            made.push(Made {
                widget,
                file,
                line: line as u32,
                column: at["column"].as_u64().unwrap_or(0) as u32,
                parent,
                text: node["textPreview"].as_str().map(str::to_string),
                ..Made::default()
            });
            kept = Some(made.len() - 1);
        }
        if let Some(children) = node["children"].as_array() {
            stack.extend(children.iter().rev().map(|c| (c, kept)));
        }
    }
    (made, semantics)
}

/// A `Semantics` widget's identifier, from its properties as the inspector lists them (`"\"b1\""`).
fn identifier_of(properties: &Value) -> Option<String> {
    let p = properties
        .as_array()?
        .iter()
        .find(|p| p["name"] == "identifier")?;
    let shown = p["description"].as_str()?;
    let id = shown.strip_prefix('"')?.strip_suffix('"')?;
    (!id.is_empty()).then(|| id.to_string())
}

pub(crate) async fn read<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut S,
    ws_path: &str,
    app: &str,
) -> Result<Sight> {
    upgrade(s, ws_path).await.map_err(|_| unreachable(app))?;
    let mut rpc = Rpc { s, next: 0, app };
    let vm = rpc.one("getVM", json!({})).await?;
    let isolates = vm["isolates"].as_array().cloned().unwrap_or_default();
    let isolate = isolates
        .iter()
        .find(|i| i["name"] == "main")
        .or_else(|| isolates.first())
        .and_then(|i| i["id"].as_str())
        .ok_or_else(|| unreachable(app))?
        .to_string();
    let info = rpc.one("getIsolate", json!({"isolateId": isolate})).await?;
    let inspected = info["extensionRPCs"]
        .as_array()
        .is_some_and(|e| e.iter().any(|m| m == TREE));
    if !inspected {
        return Err(no_inspector(app));
    }
    let root_lib = info["rootLib"]["uri"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let resolved = rpc
        .one(
            "lookupResolvedPackageUris",
            json!({"isolateId": isolate, "uris": [root_lib]}),
        )
        .await?;
    let root = resolved["uris"][0]
        .as_str()
        .and_then(|uri| root_of(&root_lib, uri))
        .ok_or_else(|| no_inspector(app))?;
    let under = root.clone();
    let (mut made, semantics) = rpc
        .many(
            TREE,
            vec![json!({"isolateId": isolate, "groupName": GROUP, "isSummaryTree": "true", "withPreviews": "true", "fullDetails": "true"})],
            move |tree| made_under(&tree["result"], &under),
        )
        .await?
        .pop()
        .ok_or_else(|| unreachable(app))?;
    let asked = semantics
        .iter()
        .map(|(_, id)| json!({"isolateId": isolate, "objectGroup": GROUP, "arg": id}))
        .collect();
    let identifiers = rpc
        .many("ext.flutter.inspector.getProperties", asked, |p| {
            identifier_of(&p["result"])
        })
        .await?;
    for ((i, _), id) in semantics.iter().zip(identifiers) {
        made[*i].identifier = id;
    }
    rpc.one(
        "ext.flutter.inspector.disposeGroup",
        json!({"isolateId": isolate, "objectGroup": GROUP}),
    )
    .await?;
    Ok(Sight {
        framework: "Flutter debug build".into(),
        note: None,
        drawn: None,
        root,
        made,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

    const CODE: &str = "s3cr3tC0de=";

    #[test]
    fn a_vm_service_is_an_address_on_this_machine_as_flutter_run_prints_or_writes_it() {
        for (given, port, path) in [
            ("http://127.0.0.1:53812/AbC-d_9=/", 53812, "/AbC-d_9=/ws"),
            ("ws://127.0.0.1:53812/AbC=/ws\n", 53812, "/AbC=/ws"),
            ("http://localhost:1/x=", 1, "/x=/ws"),
            ("http://[::1]:8181/", 8181, "/ws"),
            ("ws://127.0.0.1:8181/ws", 8181, "/ws"),
            ("ws://127.0.0.1:8181/news/ws", 8181, "/news/ws"),
        ] {
            let vm = VmService::parse(given).unwrap_or_else(|| panic!("{given}"));
            assert_eq!((vm.port, vm.ws_path.as_str()), (port, path), "{given}");
        }
        for refused in [
            "http://192.168.1.20:8181/x=/",
            "http://example.com:80/x=/",
            "http://127.0.0.1.example.com:80/x=/",
            "http://127.0.0.1@example.com:80/x=/",
            "https://127.0.0.1:80/x=/",
            "http://127.0.0.1/x=/",
            "http://127.0.0.1:99999/x=/",
            "http://127.0.0.1:80/x=/y",
            "http://127.0.0.1:80/x\r\nHost: e/",
            "127.0.0.1:80",
            "",
        ] {
            assert!(VmService::parse(refused).is_none(), "{refused}");
        }
    }

    /// A VM service as a DDS answers one that subscribes to `Service`: the registrations before the answer. With
    /// `refusal`, the reload comes back as an error holding that message.
    async fn tool(mut s: DuplexStream, registered: bool, refusal: Option<&str>) -> Vec<Value> {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(s.read_u8().await.unwrap());
        }
        s.write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
            .await
            .unwrap();
        let mut asked = Vec::new();
        while let Some(call) = client_frame(&mut s).await {
            if call["method"] == "streamListen" && registered {
                for (service, method) in [
                    ("hotRestart", "s3.hotRestart"),
                    ("reloadSources", "s3.reloadSources"),
                ] {
                    s.write_all(&server_frame(&json!({"method": "streamNotify", "params": {"streamId": "Service", "event": {"kind": "ServiceRegistered", "service": service, "method": method}}}).to_string()))
                        .await
                        .unwrap();
                }
            }
            let reply = match call["method"].as_str().unwrap() {
                "getVM" => {
                    json!({"id": call["id"], "result": {"isolates": [{"id": "isolates/9", "name": "other"}, {"id": "isolates/1", "name": "main"}]}})
                }
                "s3.reloadSources" if refusal.is_some() => {
                    json!({"id": call["id"], "error": {"code": -32603, "message": refusal}})
                }
                _ => json!({"id": call["id"], "result": {"type": "Success"}}),
            };
            asked.push(call);
            if s.write_all(&server_frame(&reply.to_string()))
                .await
                .is_err()
            {
                break;
            }
        }
        asked
    }

    async fn reload(
        registered: bool,
        refusal: Option<&'static str>,
        send: bool,
    ) -> (Reload, Vec<Value>) {
        let (mut client, server) = tokio::io::duplex(1 << 16);
        let tool = tokio::spawn(tool(server, registered, refusal));
        let ended = reload_over(&mut client, &format!("/{CODE}/ws"), "127.0.0.1:1", send).await;
        drop(client);
        (ended, tool.await.unwrap())
    }

    #[tokio::test]
    async fn a_hot_reload_calls_the_reload_flutter_run_registered_on_the_main_isolate() {
        let (ended, asked) = reload(true, None, true).await;
        assert_eq!(ended, Reload::Done);
        let call = asked.last().unwrap();
        assert_eq!(call["method"], "s3.reloadSources");
        assert_eq!(call["params"]["isolateId"], "isolates/1");
        let (ended, asked) = reload(true, None, false).await;
        assert_eq!(ended, Reload::Done);
        assert_eq!(asked.len(), 2, "attached asks nothing to reload");
    }

    #[tokio::test]
    async fn without_flutter_run_a_reload_is_unavailable_and_a_refused_one_says_so() {
        let (ended, asked) = reload(false, None, true).await;
        let Reload::Unavailable(why) = ended else {
            panic!("{ended:?}")
        };
        assert!(why.contains("no `flutter run` is attached"), "{why}");
        assert_eq!(asked.len(), 2);
        let (ended, _) = reload(true, Some("Unable to reload sources"), true).await;
        let Reload::Refused(why) = ended else {
            panic!("{ended:?}")
        };
        assert!(
            why.contains("Unable to reload sources") && !why.contains(CODE),
            "{why}"
        );
        let (ended, _) = reload(true, Some(""), true).await;
        let Reload::Refused(why) = ended else {
            panic!("{ended:?}")
        };
        assert!(
            why.contains("could not reload the change") && !why.contains("\"\""),
            "{why}"
        );
    }

    #[test]
    fn a_plain_app_s_process_is_kept_until_the_app_runs_as_another() {
        assert_eq!(pid_of("pid 4242\nI flutter: x"), Some("4242"));
        assert_eq!(pid_of("pid \n"), None);
        assert_eq!(pid_of("4242"), None);
        let mut plain = std::collections::HashSet::new();
        keep(&mut plain, "emulator-5554 dev.x 4242".into());
        keep(&mut plain, "emulator-5554 dev.y 77".into());
        keep(&mut plain, "emulator-5556 dev.x 4242".into());
        keep(&mut plain, "emulator-5554 dev.x 5151".into());
        let mut left: Vec<&str> = plain.iter().map(String::as_str).collect();
        left.sort();
        assert_eq!(
            left,
            [
                "emulator-5554 dev.x 5151",
                "emulator-5554 dev.y 77",
                "emulator-5556 dev.x 4242"
            ]
        );
    }

    #[test]
    fn the_service_is_the_last_line_the_app_logged_and_a_line_that_is_not_one_is_none() {
        let log = "The Dart VM service is listening on http://127.0.0.1:41000/oldCode=/\nI flutter : The Dart VM service is listening on http://127.0.0.1:32989/ffWLVwNkBYU=/\n";
        let s = service_of(log).unwrap();
        assert_eq!((s.port, s.ws_path.as_str()), (32989, "/ffWLVwNkBYU=/ws"));
        assert!(service_of("flutter: hello").is_none());
        assert!(
            service_of("The Dart VM service is listening on http://127.0.0.1:9/a b/").is_none()
        );
    }

    #[test]
    fn a_file_uri_is_a_path_and_the_package_root_holds_lib() {
        assert_eq!(
            path_of("file:///C:/Users/made%20up/shop/lib/main.dart").unwrap(),
            "C:/Users/made up/shop/lib/main.dart"
        );
        assert_eq!(path_of("file:///home/u/a.dart").unwrap(), "/home/u/a.dart");
        assert_eq!(
            root_of(
                "package:shop/main.dart",
                "file:///home/someone-made-up/apps/shop/lib/main.dart"
            )
            .unwrap(),
            "/home/someone-made-up/apps/shop"
        );
    }

    pub(crate) fn server_frame(payload: &str) -> Vec<u8> {
        let data = payload.as_bytes();
        let mut out = vec![0x81];
        match data.len() {
            n if n < 126 => out.push(n as u8),
            n if n < 65536 => {
                out.push(126);
                out.extend_from_slice(&(n as u16).to_be_bytes());
            }
            n => {
                out.push(127);
                out.extend_from_slice(&(n as u64).to_be_bytes());
            }
        }
        out.extend_from_slice(data);
        out
    }

    pub(crate) async fn client_frame(s: &mut DuplexStream) -> Option<Value> {
        let _ = s.read_u8().await.ok()?;
        let second = s.read_u8().await.ok()?;
        let length = match second & 0x7F {
            126 => u64::from(s.read_u16().await.ok()?),
            127 => s.read_u64().await.ok()?,
            n => u64::from(n),
        };
        let mut mask = [0; 4];
        s.read_exact(&mut mask).await.ok()?;
        let mut data = vec![0; length as usize];
        s.read_exact(&mut data).await.ok()?;
        for (i, b) in data.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
        serde_json::from_slice(&data).ok()
    }

    const ROOT: &str = "file:///home/someone-made-up/apps/shop";

    fn node(widget: &str, file: &str, line: u64, extra: Value, children: Vec<Value>) -> Value {
        let mut n = json!({
            "description": widget, "widgetRuntimeType": widget, "valueId": format!("inspector-{widget}-{line}"),
            "creationLocation": {"file": file, "line": line, "column": 11, "name": widget},
            "children": children,
        });
        for (k, v) in extra.as_object().unwrap() {
            n[k] = v.clone();
        }
        n
    }

    fn tree() -> Value {
        let main = format!("{ROOT}/lib/main.dart");
        let lib = "file:///home/someone-made-up/.pub-cache/hosted/pub.dev/material_ui-1.11.1/lib/src/ink_well.dart";
        let text = node(
            "Text",
            &main,
            121,
            json!({"textPreview": "Elevated"}),
            vec![],
        );
        let ink = node("InkWell", lib, 900, json!({}), vec![text]);
        let button = node(
            "ElevatedButton",
            &main,
            118,
            json!({"description": "ElevatedButton-[<'b1'>]"}),
            vec![ink],
        );
        let mut sem = node("Semantics", &main, 105, json!({}), vec![button]);
        for depth in 0..400 {
            sem = node("Padding", lib, depth, json!({}), vec![sem]);
        }
        node("MainApp", &main, 13, json!({}), vec![sem])
    }

    /// A Dart VM service that answers as the Flutter testbed's debug build did on the API 37 emulator, and closes
    /// the connection when the path does not hold its code. `inspector: false` answers as its profile build did.
    async fn service(mut s: DuplexStream, inspector: bool) {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(s.read_u8().await.unwrap());
        }
        let head = String::from_utf8(head).unwrap();
        if !head.starts_with(&format!("GET /{CODE}/ws ")) {
            return;
        }
        s.write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n")
            .await
            .unwrap();
        s.write_all(&server_frame(
            r#"{"jsonrpc":"2.0","method":"streamNotify","params":{}}"#,
        ))
        .await
        .unwrap();
        while let Some(call) = client_frame(&mut s).await {
            let extensions = if inspector {
                json!(["ext.flutter.debugDumpApp", TREE])
            } else {
                json!(["ext.flutter.debugDumpApp"])
            };
            let result = match call["method"].as_str().unwrap() {
                "getVM" => json!({"isolates": [{"id": "isolates/1", "name": "main"}]}),
                "getIsolate" => {
                    json!({"extensionRPCs": extensions, "rootLib": {"uri": "package:shop/main.dart"}})
                }
                "lookupResolvedPackageUris" => json!({"uris": [format!("{ROOT}/lib/main.dart")]}),
                TREE => json!({"result": tree()}),
                "ext.flutter.inspector.getProperties" => {
                    json!({"result": [{"name": "widget", "description": "Semantics"}, {"name": "identifier", "description": "\"b1\""}]})
                }
                _ => json!({"type": "Success"}),
            };
            let reply = json!({"jsonrpc": "2.0", "id": call["id"], "result": result});
            s.write_all(&server_frame(&reply.to_string()))
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn a_debug_builds_tree_deeper_than_a_json_parsers_limit_gives_the_apps_own_widgets_with_their_identifiers()
     {
        let (mut client, server) = tokio::io::duplex(1 << 20);
        tokio::spawn(service(server, true));
        let sight = read(&mut client, &format!("/{CODE}/ws"), "com.example.shop")
            .await
            .unwrap();
        assert_eq!(sight.root, "/home/someone-made-up/apps/shop");
        type Row<'a> = (
            &'a str,
            &'a str,
            u32,
            Option<usize>,
            Option<&'a str>,
            Option<&'a str>,
        );
        let shown: Vec<Row> = sight
            .made
            .iter()
            .map(|m| {
                (
                    m.widget.as_str(),
                    m.file.as_str(),
                    m.line,
                    m.parent,
                    m.text.as_deref(),
                    m.identifier.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                ("MainApp", "lib/main.dart", 13, None, None, None),
                ("Semantics", "lib/main.dart", 105, Some(0), None, Some("b1")),
                ("ElevatedButton", "lib/main.dart", 118, Some(1), None, None),
                (
                    "Text",
                    "lib/main.dart",
                    121,
                    Some(2),
                    Some("Elevated"),
                    None
                ),
            ]
        );
        assert!(!format!("{sight:?}").contains("someone"));
    }

    #[tokio::test]
    async fn a_build_without_the_inspector_or_a_wrong_code_says_so_and_no_error_holds_the_code() {
        let (mut client, server) = tokio::io::duplex(1 << 20);
        tokio::spawn(service(server, false));
        let e = read(&mut client, &format!("/{CODE}/ws"), "com.example.shop")
            .await
            .unwrap_err();
        assert!(
            e.to_string()
                .contains("has no widget inspector, as in a profile or release build"),
            "{e}"
        );
        let (mut client, server) = tokio::io::duplex(1 << 20);
        tokio::spawn(service(server, true));
        let e = read(&mut client, "/wrongCode=/ws", "com.example.shop")
            .await
            .unwrap_err();
        assert!(e.to_string().contains("did not answer"), "{e}");
        for e in [e, no_inspector("x")] {
            let all = format!("{e} {e:?}");
            assert!(!all.contains(CODE) && !all.contains("wrongCode"), "{all}");
        }
    }
}
