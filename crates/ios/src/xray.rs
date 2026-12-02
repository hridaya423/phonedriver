//! The requests of an app on a Simulator, read from CFNetwork's own log (decision D420).
//!
//! An app launched with `CFNETWORK_DIAGNOSTICS=3` makes CFNetwork log each task: when it resumed, the method and host
//! of the request it enqueued, the request line of a cleartext request as the wire dump shows it, and a summary with
//! the status and the times. Apple redacts every path in those lines as `<redacted>`, and a TLS request has no wire
//! dump, so an https request is known by its method and host only.

use std::collections::{HashMap, VecDeque};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use phonedriver_core::device::Result;
use phonedriver_core::error::Error;
use phonedriver_core::requests::{Outcome, Requests};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::task::JoinHandle;

use crate::simulator::{Spawned, spawn_args, xcrun_simctl};

/// What a request line shows for a path nobody can read.
const HIDDEN: &str = "/…";

/// The first line `log stream` prints once it filters, before any entry.
const READY: &str = "Filtering the log data";

/// The task id inside `Task <UUID>.<n>`, as `UUID.n`.
fn task_of(message: &str) -> Option<String> {
    let rest = message.strip_prefix("Task <")?;
    let (uuid, rest) = rest.split_once(">.<")?;
    let (n, _) = rest.split_once('>')?;
    Some(format!("{uuid}.{n}"))
}

/// The value of `key=` in a summary's braces.
fn field(message: &str, key: &str) -> Option<u64> {
    let at = message.find(&format!("{key}="))? + key.len() + 1;
    let digits: String = message[at..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// `POST http://host/<redacted>` of a `Protocol Enqueue` line, as the method and `http://host`.
fn enqueued(message: &str) -> Option<(String, String)> {
    let rest = message.split("Protocol Enqueue: request ").nth(1)?;
    let mut words = rest.split_whitespace();
    let method = words.next()?.to_string();
    let url = words.next()?;
    let origin = url.split("/<redacted>").next()?;
    Some((method, origin.to_string()))
}

/// The bytes of a `RAW-SEND` dump's first chunk, and the connection they went down: the hex columns of each row, cut
/// at the length the chunk says it holds. `None` for a continuation.
fn wire(message: &str) -> Option<(u32, Vec<u8>)> {
    let mut rows = message.lines().filter(|l| l.starts_with("RAW-SEND ("));
    let head = rows.next()?;
    let conn: u32 = head
        .strip_prefix("RAW-SEND (")?
        .split(')')
        .next()?
        .parse()
        .ok()?;
    if message.contains("RAW-SEND continuation") {
        return None;
    }
    let (_, len) = head.split_once("data [")?;
    let len: usize = len.split(']').next()?.trim().parse().ok()?;
    let mut bytes = Vec::with_capacity(len);
    for row in rows {
        let Some((_, data)) = row.split_once("| > ") else {
            continue;
        };
        let Some((offset, hex)) = data.split_once(": ") else {
            continue;
        };
        if offset.len() != 8 || !offset.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let digits: Vec<u8> = hex
            .chars()
            .take(40)
            .filter_map(|c| c.to_digit(16).map(|d| d as u8))
            .collect();
        bytes.extend(digits.as_chunks::<2>().0.iter().map(|p| p[0] * 16 + p[1]));
    }
    bytes.truncate(len);
    Some((conn, bytes))
}

/// The method, the target and the `Host` header of the request a dump starts with.
fn request_line(bytes: &[u8]) -> Option<(String, String, Option<String>)> {
    let text = String::from_utf8_lossy(bytes);
    let mut lines = text.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let method = first.next()?.to_string();
    let target = first.next()?.to_string();
    if !target.starts_with('/') || method.is_empty() {
        return None;
    }
    let host = lines
        .find_map(|l| l.strip_prefix("Host: "))
        .map(str::to_string);
    Some((method, target, host))
}

/// Turns the lines of the log into the requests of a `Requests` log. Nothing but the request line, the host, the
/// status and the times is read from what CFNetwork logs; headers and bodies of a cleartext request are in the dump
/// and are dropped with it.
pub struct Reader {
    log: Arc<Requests>,
    /// Tasks that resumed and whose request has not been enqueued, oldest first.
    unpaired: VecDeque<String>,
    /// The scheme and host of each task's request, once enqueued.
    origin: HashMap<String, String>,
    /// The task using each connection.
    using: HashMap<u32, String>,
    /// How long a task that failed ran, until its error line says how.
    failed: HashMap<String, Duration>,
    /// Redirections announced whose new request has not been enqueued: the task is the same one.
    redirects: usize,
}

impl Reader {
    pub fn new(log: Arc<Requests>) -> Reader {
        Reader {
            log,
            unpaired: VecDeque::new(),
            origin: HashMap::new(),
            using: HashMap::new(),
            failed: HashMap::new(),
            redirects: 0,
        }
    }

    /// One line of `log stream --style ndjson`.
    pub fn feed(&mut self, line: &str) {
        let wanted = [
            "resuming,",
            "Protocol Enqueue",
            "now using Connection",
            "RAW-SEND",
            "summary for task",
            "finished with error",
            "Redirection:",
        ];
        if !wanted.iter().any(|w| line.contains(w)) {
            return;
        }
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            return;
        };
        if let Some(message) = entry["eventMessage"].as_str() {
            self.message(message);
        }
    }

    fn message(&mut self, m: &str) {
        if let Some(task) = task_of(m) {
            if m.contains(" resuming,") {
                self.unpaired.push_back(task);
            } else if let Some(n) = m.split("now using Connection ").nth(1) {
                if let Ok(conn) = n.trim().parse() {
                    self.using.insert(conn, task);
                }
            } else if m.contains("summary for task success") {
                self.unpaired.retain(|t| *t != task);
                let took =
                    field(m, "response_start_ms").or_else(|| field(m, "transaction_duration_ms"));
                let status = field(m, "response_status").and_then(|s| u16::try_from(s).ok());
                if let (Some(status), Some(took)) = (status, took) {
                    self.log
                        .ended(&task, Outcome::Status(status), Duration::from_millis(took));
                }
                self.origin.remove(&task);
            } else if m.contains("summary for task failure") {
                self.unpaired.retain(|t| *t != task);
                let took = field(m, "transaction_duration_ms").unwrap_or(0);
                self.failed.insert(task, Duration::from_millis(took));
            } else if let Some(code) = m.split("finished with error [").nth(1) {
                let took = self.failed.remove(&task).unwrap_or_default();
                let canceled = code.starts_with("-999]");
                let outcome = if canceled {
                    Outcome::Canceled
                } else {
                    Outcome::Failed
                };
                self.log.ended(&task, outcome, took);
                self.origin.remove(&task);
            }
        } else if m.contains("\nRedirection: ") {
            self.redirects += 1;
        } else if let Some((method, origin)) = enqueued(m) {
            if self.redirects > 0 {
                self.redirects -= 1;
            } else if let Some(task) = self.unpaired.pop_front() {
                self.log
                    .began(&task, &method, &format!("{origin}{HIDDEN}"), "");
                self.origin.insert(task, origin);
            }
        } else if let Some((conn, bytes)) = wire(m)
            && let Some(task) = self.using.get(&conn)
            && let Some((method, target, host)) = request_line(&bytes)
            && let Some(origin) = self.origin.get(task)
        {
            let host = host.unwrap_or_else(|| {
                origin
                    .split_once("://")
                    .map_or(origin.clone(), |(_, h)| h.to_string())
            });
            let scheme = origin.split("://").next().unwrap_or("http");
            self.log
                .began(task, &method, &format!("{scheme}://{host}{target}"), "");
        }
    }
}

/// The predicate for the log of one app's CFNetwork: the app's own folder, and the subsystem.
pub fn predicate(container: &str) -> std::result::Result<String, String> {
    let scope = crate::simulator::container_predicate(container)?;
    Ok(format!("{scope} AND subsystem == \"com.apple.CFNetwork\""))
}

/// A running `log stream` of one app's requests, ending with the value.
pub struct Follow {
    task: JoinHandle<()>,
    pub log: Arc<Requests>,
}

impl Drop for Follow {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Follow {
    /// Starts the stream for the app whose folder is `container` on `udid`, and returns once it filters, so an app
    /// launched next has its first request heard.
    pub async fn start(
        udid: &str,
        system: &std::path::Path,
        container: &str,
        log: Arc<Requests>,
    ) -> Result<Follow> {
        let command = format!(
            "log stream --style ndjson --level debug --predicate '{}'",
            predicate(container).map_err(|detail| Error::Refused { detail })?
        );
        let args =
            spawn_args(udid, &command, system).map_err(|detail| Error::Refused { detail })?;
        Follow::run(xcrun_simctl(&args), log).await
    }

    async fn run(mut command: Command, log: Arc<Requests>) -> Result<Follow> {
        let mut child = command
            .env("LC_CTYPE", "UTF-8")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map(Spawned)
            .map_err(|e| Error::Transport {
                detail: format!("cannot run xcrun simctl (is Xcode installed?): {e}"),
            })?;
        let mut lines = BufReader::new(child.0.stdout.take().ok_or_else(|| Error::Transport {
            detail: "the log stream has no output to read".into(),
        })?)
        .lines();
        let first = tokio::time::timeout(Duration::from_secs(10), lines.next_line()).await;
        if !matches!(&first, Ok(Ok(Some(l))) if l.starts_with(READY)) {
            return Err(Error::Transport {
                detail: "the Simulator's log stream did not start".into(),
            });
        }
        let mut reader = Reader::new(log.clone());
        let task = tokio::spawn(async move {
            let _child = child;
            while let Ok(Some(line)) = lines.next_line().await {
                reader.feed(&line);
            }
        });
        Ok(Follow { task, log })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::Instant;

    const LOCAL: &str = include_str!("../tests/fixtures/xray/local.ndjson");
    const TIMEOUT: &str = include_str!("../tests/fixtures/xray/timeout.ndjson");
    const MIXED: &str = include_str!("../tests/fixtures/xray/mixed.ndjson");
    const REDIRECT: &str = include_str!("../tests/fixtures/xray/redirect.ndjson");

    fn read(fixture: &str) -> Vec<String> {
        let log = Arc::new(Requests::default());
        let mut reader = Reader::new(log.clone());
        let began = Instant::now();
        for line in fixture.lines() {
            reader.feed(line);
        }
        let seen = log.since(began);
        let mut out: Vec<String> = seen.iter().filter_map(|r| r.line(Instant::now())).collect();
        out.sort();
        out
    }

    fn trimmed(out: &[String]) -> Vec<String> {
        out.iter()
            .map(|l| {
                l.rsplit_once(" in ")
                    .map_or(l.clone(), |(a, _)| a.to_string())
            })
            .collect()
    }

    /// `sh` stands in for `simctl spawn`: it prints the stream's first line and writes down a SIGTERM, which simctl
    /// passes to the program inside the Simulator and SIGKILL does not.
    #[cfg(unix)]
    fn stream(heard: &std::path::Path) -> Command {
        let mut command = Command::new("sh");
        command
            .arg("-c")
            .arg(format!(
                "trap 'echo term > \"$0\"; exit 0' TERM; echo '{READY} using'; while :; do sleep 0.05; done"
            ))
            .arg(heard);
        command
    }

    #[cfg(unix)]
    fn heard_term(heard: &std::path::Path) -> bool {
        (0..100).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(50));
            std::fs::read_to_string(heard).is_ok_and(|s| s.contains("term"))
        })
    }

    #[cfg(unix)]
    #[test]
    fn a_stream_is_ended_so_that_none_is_left_inside_the_simulator_when_dropped_or_when_the_daemon_stops()
     {
        let dir = tempfile::tempdir().unwrap();
        for daemon_stops in [false, true] {
            let heard = dir.path().join(format!("heard-{daemon_stops}"));
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let follow = runtime
                .block_on(Follow::run(stream(&heard), Arc::default()))
                .unwrap();
            if daemon_stops {
                std::mem::forget(follow);
                drop(runtime);
            } else {
                runtime.block_on(async {
                    drop(follow);
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                });
            }
            assert!(heard_term(&heard), "daemon stops: {daemon_stops}");
        }
    }

    #[tokio::test]
    async fn a_cleartext_request_is_named_by_its_wire_dump_and_its_summary() {
        let out = read(LOCAL);
        assert_eq!(
            trimmed(&out),
            [
                "GET 127.0.0.1:61796/api/missing 404",
                "GET 127.0.0.1:61796/api/orders 200",
                "POST 127.0.0.1:61796/api/address 422"
            ],
            "{out:?}"
        );
        assert!(out[2].ends_with(" in 6 ms"), "{out:?}");
    }

    #[tokio::test]
    async fn a_request_that_timed_out_failed_and_one_that_waited_three_seconds_took_that_long() {
        let out = read(TIMEOUT);
        assert_eq!(
            out,
            [
                "GET 127.0.0.1:62113/api/ping failed in 4.0 s",
                "POST 127.0.0.1:62113/api/sync 200 in 3.2 s"
            ]
        );
    }

    #[tokio::test]
    async fn an_https_request_is_named_by_its_host_and_its_path_is_not_claimed() {
        let out = read(MIXED);
        assert_eq!(
            trimmed(&out),
            [
                "GET 127.0.0.1/… failed",
                "GET example.com/… 200",
                "GET github.com/… 200"
            ],
            "{out:?}"
        );
    }

    #[tokio::test]
    async fn a_redirected_request_shows_its_last_address_and_last_answer_and_takes_nobody_elses_place()
     {
        let out = read(REDIRECT);
        assert_eq!(
            trimmed(&out),
            ["GET 127.0.0.1:65477/api/new 200"],
            "{out:?}"
        );
        let log = Arc::new(Requests::default());
        let mut reader = Reader::new(log.clone());
        let began = Instant::now();
        let say = |reader: &mut Reader, m: &str| {
            reader.feed(&serde_json::json!({"eventMessage": m}).to_string());
        };
        say(&mut reader, "Task <A>.<1> resuming, timeouts(60.0, 1.0)");
        say(
            &mut reader,
            "{\nProtocol Enqueue: request GET https://a.example/<redacted>\n}",
        );
        say(&mut reader, "Task <B>.<2> resuming, timeouts(60.0, 1.0)");
        say(
            &mut reader,
            "{\nRedirection: (null)\n     Loader: request GET https://a.example/<redacted>\n}",
        );
        say(
            &mut reader,
            "{\nProtocol Enqueue: request GET https://a.example/<redacted>\n}",
        );
        say(
            &mut reader,
            "{\nProtocol Enqueue: request POST https://b.example/<redacted>\n}",
        );
        say(
            &mut reader,
            "Task <B>.<2> summary for task success {transaction_duration_ms=9, response_status=201, response_start_ms=9}",
        );
        let out: Vec<String> = log
            .since(began)
            .iter()
            .filter_map(|r| r.line(Instant::now()))
            .collect();
        assert_eq!(out.len(), 2, "{out:?}");
        assert!(
            out.contains(&"POST b.example/… 201 in 9 ms".to_string()),
            "{out:?}"
        );
    }

    fn dump(conn: u32, bytes: &[u8]) -> String {
        let mut out = format!(
            "{{ fd: {conn} }} RAW-SEND {}: (null)\nRAW-SEND ({conn}) | > data [ {} ] bytes {{\n",
            bytes.len(),
            bytes.len()
        );
        for (i, row) in bytes.chunks(16).enumerate() {
            let mut hex = String::new();
            for pair in row.chunks(2) {
                for b in pair {
                    hex.push_str(&format!("{b:02x}"));
                }
                hex.push(' ');
            }
            out.push_str(&format!(
                "RAW-SEND ({conn}) | > {:08x}: {hex:<40}   x\n",
                i * 16
            ));
        }
        out.push_str(&format!("RAW-SEND ({conn}) | > }}\n}}"));
        out
    }

    #[tokio::test]
    async fn two_requests_to_one_host_keep_their_own_path_method_and_status_whatever_order_their_enqueues_came_in()
     {
        let log = Arc::new(Requests::default());
        let mut reader = Reader::new(log.clone());
        let began = Instant::now();
        let say = |reader: &mut Reader, m: &str| {
            reader.feed(&serde_json::json!({"eventMessage": m}).to_string());
        };
        say(&mut reader, "Task <A>.<1> resuming, timeouts(60.0, 1.0)");
        say(&mut reader, "Task <B>.<2> resuming, timeouts(60.0, 1.0)");
        say(
            &mut reader,
            "{\nProtocol Enqueue: request POST http://127.0.0.1/<redacted>\n}",
        );
        say(
            &mut reader,
            "{\nProtocol Enqueue: request GET http://127.0.0.1/<redacted>\n}",
        );
        say(&mut reader, "Task <A>.<1> now using Connection 1");
        say(&mut reader, "Task <B>.<2> now using Connection 3");
        say(
            &mut reader,
            &dump(1, b"GET /api/orders HTTP/1.1\r\nHost: 127.0.0.1:80\r\n"),
        );
        say(
            &mut reader,
            &dump(3, b"POST /api/address HTTP/1.1\r\nHost: 127.0.0.1:80\r\n"),
        );
        say(
            &mut reader,
            "Task <B>.<2> summary for task success {transaction_duration_ms=6, response_status=422, response_start_ms=5}",
        );
        say(
            &mut reader,
            "Task <A>.<1> summary for task success {transaction_duration_ms=3, response_status=200, response_start_ms=2}",
        );
        let mut out: Vec<String> = log
            .since(began)
            .iter()
            .filter_map(|r| r.line(Instant::now()))
            .collect();
        out.sort();
        assert_eq!(
            out,
            [
                "GET 127.0.0.1:80/api/orders 200 in 2 ms",
                "POST 127.0.0.1:80/api/address 422 in 5 ms"
            ]
        );
    }

    #[tokio::test]
    async fn a_task_that_never_enqueued_is_not_a_request_and_does_not_shift_the_next() {
        let log = Arc::new(Requests::default());
        let mut reader = Reader::new(log.clone());
        let began = Instant::now();
        let say = |reader: &mut Reader, m: &str| {
            reader.feed(&serde_json::json!({"eventMessage": m}).to_string());
        };
        say(&mut reader, "Task <A>.<1> resuming, timeouts(60.0, 1.0)");
        say(
            &mut reader,
            "Task <A>.<1> summary for task success {transaction_duration_ms=1, response_status=200, response_start_ms=1, cache_hit=true}",
        );
        say(&mut reader, "Task <B>.<2> resuming, timeouts(60.0, 1.0)");
        say(
            &mut reader,
            "CFNetwork Diagnostics [3:1] 1 {\nProtocol Enqueue: request PUT https://api.example/<redacted>\n} [3:1]",
        );
        say(
            &mut reader,
            "Task <B>.<2> summary for task success {transaction_duration_ms=40, response_status=500, response_start_ms=38}",
        );
        let out: Vec<String> = log
            .since(began)
            .iter()
            .filter_map(|r| r.line(Instant::now()))
            .collect();
        assert_eq!(out, ["PUT api.example/… 500 in 38 ms"]);
    }

    #[tokio::test]
    async fn a_canceled_task_is_canceled_and_a_status_never_comes_from_a_failure() {
        let log = Arc::new(Requests::default());
        let mut reader = Reader::new(log.clone());
        let began = Instant::now();
        let say = |reader: &mut Reader, m: &str| {
            reader.feed(&serde_json::json!({"eventMessage": m}).to_string());
        };
        say(&mut reader, "Task <C>.<1> resuming, timeouts(60.0, 1.0)");
        say(
            &mut reader,
            "CFNetwork Diagnostics [3:1] 1 {\nProtocol Enqueue: request GET https://api.example/<redacted>\n} [3:1]",
        );
        say(
            &mut reader,
            "Task <C>.<1> summary for task failure {transaction_duration_ms=12, response_status=-1}",
        );
        say(
            &mut reader,
            "Task <C>.<1> finished with error [-999] Error Domain=NSURLErrorDomain Code=-999",
        );
        let out: Vec<String> = log
            .since(began)
            .iter()
            .filter_map(|r| r.line(Instant::now()))
            .collect();
        assert_eq!(out, ["GET api.example/… canceled in 12 ms"]);
    }

    #[test]
    fn the_stream_is_scoped_to_the_apps_folder_and_to_cfnetwork() {
        let container = "/x/Bundle/Application/1F2E3D4C-0000-4ABC-8DEF-0123456789AB/Testbed.app";
        assert_eq!(
            predicate(container).unwrap(),
            "processImagePath CONTAINS \"/1F2E3D4C-0000-4ABC-8DEF-0123456789AB/Testbed.app/\" AND subsystem == \"com.apple.CFNetwork\""
        );
        assert!(predicate("Testbed.app").is_err());
    }
}
