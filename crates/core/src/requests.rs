//! The requests the page in front makes, as its browser reports them, and the lines a reply gives them (decisions
//! D214 to D216). A line is a method, a path, a status and a time: never a header, a body, a query value or a
//! user name, and the host only when it is not the page's.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::Instant;

/// How many requests a device keeps, oldest dropped first.
const KEPT: usize = 256;

/// How many request lines a reply holds before it counts the rest.
pub const SHOWN: usize = 3;

/// The characters of a path a line keeps; a longer one is cut at a `/`, so no segment is cut in two.
const PATH_CHARS: usize = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Running,
    Status(u16),
    /// No response: the connection failed or was refused.
    Failed,
    /// The page stopped it itself, as a page that navigates away does.
    Canceled,
    /// An encrypted exchange that was answered, with the bytes that crossed in both directions: the status is not
    /// visible (decision D424).
    Opaque(u64),
    /// A connection that broke before any answer (decision D424).
    Lost(Lost),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lost {
    /// The server answered the first packet with a reset.
    Refused,
    /// The server reset the connection.
    Reset,
    /// Nothing answered within the time a connection is given.
    TimedOut,
    /// The server sent a TLS alert in the clear, by its code.
    Alert(u8),
    /// The app closed the connection with no answer to what it sent.
    Abandoned,
    /// The server closed the connection with no answer.
    Closed,
}

impl Lost {
    fn words(self, time: &str) -> String {
        match self {
            Lost::Refused => format!("refused in {time}"),
            Lost::Reset => format!("reset in {time}"),
            Lost::TimedOut => format!("timed out after {time}"),
            Lost::Abandoned => format!("abandoned by the app after {time}, no answer"),
            Lost::Closed => format!("closed by the server after {time}, no answer"),
            Lost::Alert(code) => {
                let name = match code {
                    40 => "handshake_failure",
                    42 => "bad_certificate",
                    43 => "unsupported_certificate",
                    44 => "certificate_revoked",
                    45 => "certificate_expired",
                    46 => "certificate_unknown",
                    47 => "illegal_parameter",
                    48 => "unknown_ca",
                    70 => "protocol_version",
                    71 => "insufficient_security",
                    80 => "internal_error",
                    112 => "unrecognized_name",
                    120 => "no_application_protocol",
                    other => return format!("failed with TLS alert {other} in {time}"),
                };
                format!("failed with TLS alert {name} in {time}")
            }
        }
    }
}

/// `4.2 kB`: bytes under a thousand as they are, then one decimal.
fn size(bytes: u64) -> String {
    match bytes {
        0..1000 => format!("{bytes} B"),
        1000..1_000_000 => format!("{:.1} kB", bytes as f64 / 1000.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_000_000.0),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub id: String,
    pub method: String,
    pub url: String,
    /// The page that made it, for telling its host from another.
    pub page: String,
    pub began: Instant,
    /// From the start to the response, or to the failure.
    pub took: Option<Duration>,
    pub outcome: Outcome,
}

impl Request {
    pub fn failed(&self) -> bool {
        matches!(self.outcome, Outcome::Failed | Outcome::Lost(_))
            || matches!(self.outcome, Outcome::Status(s) if s >= 400)
    }

    pub fn finished(&self) -> bool {
        self.outcome != Outcome::Running
    }

    /// How long it has taken: its own time when it ended, else the time since it began.
    fn length(&self, now: Instant) -> Duration {
        self.took
            .unwrap_or_else(|| now.saturating_duration_since(self.began))
    }

    /// `POST /api/checkout 422 in 310 ms`, or `None` for a URL that is not on the network (`data:`, `blob:`).
    pub fn line(&self, now: Instant) -> Option<String> {
        self.line_as(None, now)
    }

    /// `line`, with `instead` where the host, path and query would be.
    pub fn line_as(&self, instead: Option<&str>, now: Instant) -> Option<String> {
        let shown = shown(&self.url, &self.page)?;
        let path = instead.map_or(shown, str::to_string);
        let time = took(self.length(now));
        let method = &self.method;
        Some(match self.outcome {
            Outcome::Running => format!("{method} {path} still running after {time}"),
            Outcome::Status(status) => format!("{method} {path} {status} in {time}"),
            Outcome::Failed => format!("{method} {path} failed in {time}"),
            Outcome::Canceled => format!("{method} {path} canceled in {time}"),
            Outcome::Opaque(bytes) => format!(
                "{method} {path} encrypted: status not visible, {} in {time}",
                size(bytes)
            ),
            Outcome::Lost(lost) => format!("{method} {path} {}", lost.words(&time)),
        })
    }
}

/// `310 ms` under a second, `2.1 s` from one on.
fn took(d: Duration) -> String {
    let ms = d.as_millis();
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.1} s", d.as_secs_f64())
    }
}

/// The lines for the requests of one action. By default only the ones that explain something: the failed, then
/// the ones still running. With `all`, every one, the slowest first. At most `SHOWN`, then a count of the rest.
pub fn lines(requests: &[Request], all: bool, instead: Option<&str>, now: Instant) -> Vec<String> {
    let mut picked: Vec<&Request> = requests
        .iter()
        .filter(|r| shown(&r.url, &r.page).is_some())
        .collect();
    if all {
        picked.sort_by_key(|r| std::cmp::Reverse(r.length(now)));
    } else {
        picked.retain(|r| r.failed() || !r.finished());
        picked.sort_by_key(|r| !r.failed());
    }
    let rest = picked.split_off(picked.len().min(SHOWN));
    let mut out: Vec<String> = picked
        .iter()
        .filter_map(|r| r.line_as(instead, now))
        .collect();
    if !rest.is_empty() {
        let n = rest.len();
        out.push(if all {
            format!("+{n} more")
        } else if rest.iter().all(|r| r.failed()) {
            format!("+{n} more failed")
        } else if rest.iter().all(|r| !r.finished()) {
            format!("+{n} more still running")
        } else {
            format!("+{n} more")
        });
    }
    out
}

fn split_url(url: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    if !matches!(scheme, "http" | "https" | "ws" | "wss") {
        return None;
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    Some((host, &rest[end..]))
}

/// The part of `url` a line shows: the path, the query's keys with their values left out, and the host before them
/// when it is not `page`'s. A user name or password in the URL is never shown.
pub fn shown(url: &str, page: &str) -> Option<String> {
    let (host, rest) = split_url(url)?;
    let rest = rest.split('#').next().unwrap_or_default();
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let mut out = String::new();
    if split_url(page).is_none_or(|(own, _)| !own.eq_ignore_ascii_case(host)) {
        out.push_str(host);
    }
    let path = decoded(path);
    if path.is_empty() {
        out.push('/');
    } else if path.chars().count() > PATH_CHARS {
        let cut: String = path.chars().take(PATH_CHARS).collect();
        out.push_str(&cut[..cut.rfind('/').unwrap_or(0)]);
        out.push_str("/…");
    } else {
        out.push_str(&path);
    }
    let keys: Vec<String> = query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((key, _)) => format!("{}=…", decoded(key)),
            None => decoded(p),
        })
        .collect();
    if !keys.is_empty() {
        out.push('?');
        out.push_str(&keys.join("&"));
    }
    Some(out)
}

/// Percent escapes turned back into characters, so a secret in a path is the text the daemon masks; control
/// characters become `�`.
fn decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        match (
            bytes[i],
            bytes.get(i + 1).copied().and_then(hex),
            bytes.get(i + 2).copied().and_then(hex),
        ) {
            (b'%', Some(hi), Some(lo)) => {
                out.push((hi * 16 + lo) as u8);
                i += 3;
            }
            (b, _, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out)
        .chars()
        .map(|c| if c.is_control() { '\u{FFFD}' } else { c })
        .collect()
}

/// The requests a device saw, newest last, shared by the device that hears of them and the daemon that reads them.
pub struct Requests {
    kept: Mutex<VecDeque<Request>>,
    changed: watch::Sender<u64>,
    lag: AtomicU64,
}

/// The method of a connection seen before its request was read.
pub const CONNECTING: &str = "TCP";

impl Default for Requests {
    fn default() -> Requests {
        Requests {
            kept: Mutex::new(VecDeque::new()),
            changed: watch::channel(0).0,
            lag: AtomicU64::new(0),
        }
    }
}

impl Requests {
    /// How late the source of this log can be with what it saw: a phone's packet service hands them over in batches.
    pub fn set_delivery_lag(&self, lag: Duration) {
        self.lag.store(lag.as_millis() as u64, Ordering::Relaxed);
    }

    /// Waits while a request since `since` is a connection whose request has not been read and could still arrive
    /// within the delivery lag, so that a reply made now names the request and not only its connection.
    pub async fn settled(&self, since: Instant) {
        let lag = Duration::from_millis(self.lag.load(Ordering::Relaxed));
        loop {
            let wait = self
                .kept
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .filter(|r| {
                    r.began >= since && r.method == CONNECTING && r.outcome == Outcome::Running
                })
                .map(|r| lag.saturating_sub(r.began.elapsed()))
                .max();
            match wait {
                Some(left) if !left.is_zero() => {
                    tokio::time::sleep(left.min(Duration::from_millis(50))).await
                }
                _ => return,
            }
        }
    }

    fn change(&self, f: impl FnOnce(&mut VecDeque<Request>) -> bool) {
        let changed = f(&mut self.kept.lock().unwrap_or_else(|e| e.into_inner()));
        if changed {
            self.changed.send_modify(|n| *n += 1);
        }
    }

    /// A request began now. A second start with the same id is a redirect, or a better reading of the same request:
    /// the request keeps its start and its place, and takes the new method and URL.
    pub fn began(&self, id: &str, method: &str, url: &str, page: &str) {
        self.change(|kept| {
            if let Some(r) = kept.iter_mut().find(|r| r.id == id) {
                r.method = method.to_string();
                r.url = url.to_string();
                return true;
            }
            if kept.len() == KEPT {
                kept.pop_front();
            }
            kept.push_back(Request {
                id: id.to_string(),
                method: method.to_string(),
                url: url.to_string(),
                page: page.to_string(),
                began: Instant::now(),
                took: None,
                outcome: Outcome::Running,
            });
            true
        });
    }

    /// The request ended with `outcome` after `took`. An end for a request that was not seen begin is dropped.
    pub fn ended(&self, id: &str, outcome: Outcome, took: Duration) {
        self.change(|kept| match kept.iter_mut().find(|r| r.id == id) {
            Some(r) if r.outcome == Outcome::Running => {
                r.outcome = outcome;
                r.took = Some(took);
                true
            }
            _ => false,
        });
    }

    /// Drops a request that is still running: one that ended with no response and no failure to say how it went.
    pub fn forget(&self, id: &str) {
        self.change(|kept| {
            let before = kept.len();
            kept.retain(|r| r.id != id || r.outcome != Outcome::Running);
            kept.len() != before
        });
    }

    /// Every request that began at `since` or later, oldest first.
    pub fn since(&self, since: Instant) -> Vec<Request> {
        self.kept
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|r| r.began >= since)
            .cloned()
            .collect()
    }

    /// Changes each time a request begins or ends.
    pub fn watch(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "https://shop.example/cart";

    #[tokio::test]
    async fn a_reply_waits_out_the_delivery_lag_for_a_connection_whose_request_is_not_read_yet() {
        let log = Requests::default();
        log.set_delivery_lag(Duration::from_millis(200));
        let since = Instant::now();
        log.began("c1", CONNECTING, "http://shop.example:8080/…", "");
        let at = Instant::now();
        log.settled(since).await;
        let waited = at.elapsed();
        assert!(
            waited >= Duration::from_millis(190) && waited < Duration::from_millis(400),
            "{waited:?}"
        );

        log.began("c2", CONNECTING, "http://shop.example:8080/…", "");
        log.began("c2", "POST", "http://shop.example:8080/api/address", "");
        log.ended("c1", Outcome::Status(200), Duration::from_millis(5));
        let at = Instant::now();
        log.settled(since).await;
        assert!(
            at.elapsed() < Duration::from_millis(50),
            "a request that was read is not waited for"
        );
    }

    #[test]
    fn a_line_shows_the_path_and_the_query_keys_but_never_a_value_or_a_user() {
        assert_eq!(
            shown("https://shop.example/search?q=shoes&page=2#top", PAGE).as_deref(),
            Some("/search?q=…&page=…")
        );
        assert_eq!(
            shown("https://ada:hunter22@api.example:8443/v1/me", PAGE).as_deref(),
            Some("api.example:8443/v1/me")
        );
        assert_eq!(shown("https://SHOP.example", PAGE).as_deref(), Some("/"));
        assert_eq!(shown("data:image/png;base64,AAAA", PAGE), None);
        assert_eq!(
            shown("https://shop.example/users/Jos%C3%A9%0A/x?flag", PAGE).as_deref(),
            Some("/users/José\u{FFFD}/x?flag")
        );
    }
}
