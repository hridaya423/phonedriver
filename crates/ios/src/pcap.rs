//! The requests of an app on a physical iPhone, read from the packets lockdown's `com.apple.pcapd` streams (decision
//! D424).
//!
//! pcapd sends every packet the phone's interfaces carry, each tagged with the process that sent it and the process
//! it acted for. Only the packets of the app being driven are looked at: all others are dropped on arrival, and what
//! is kept of the app's own is a flow's host, method, status or failure, byte count and times; no payload is stored.
//! A TLS flow is named by the server name in its ClientHello (or the DNS answer the app was given for its address);
//! what happens inside it is encrypted, so its status is not visible. A cleartext HTTP/1.x request is read whole.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use phonedriver_core::requests::{Lost, Outcome, Requests};
use tokio::task::JoinHandle;

/// How long a connection is given to answer its first packet, and how long a sent request waits for any answer.
const SYN_WAIT: Duration = Duration::from_secs(10);
const ANSWER_WAIT: Duration = Duration::from_secs(15);
/// A flow that has been answered and then goes quiet this long is an exchange that ended.
const QUIET: Duration = Duration::from_secs(1);
/// Numbers the flows of every capture of the process, so a later capture into the same log never takes an earlier
/// one's rows.
static FLOWS: AtomicU64 = AtomicU64::new(0);
/// How late the phone's packet service can be with a packet: it hands them over in batches, and the packets of a
/// Testbed's POSTs reached the host between 0 and 997 ms after the phone sent them.
pub const DELIVERY_LAG: Duration = Duration::from_millis(1200);
/// How many addresses and names the app was given are kept to name its connections.
const NAMES: usize = 512;

/// A TLS application-data record big enough to be a request: a close (24 bytes), an HTTP/2 settings acknowledgement
/// (31) and a window update (35) are smaller. An HTTP/2 request that repeats an earlier one is as small as 37.
fn is_record(payload: &[u8]) -> bool {
    payload.len() >= 36 && payload[0] == 0x17 && payload[1] == 0x03
}

/// One packet as pcapd sent it: the processes it names, its time in microseconds on the phone's clock, and the bytes
/// from the IP header on.
#[derive(Debug, Clone)]
pub struct Packet {
    pub comm: String,
    pub ecomm: String,
    pub at_us: u64,
    pub ip: Vec<u8>,
}

impl From<idevice::services::pcapd::DevicePacket> for Packet {
    fn from(p: idevice::services::pcapd::DevicePacket) -> Packet {
        Packet {
            comm: p.comm,
            ecomm: p.ecomm,
            at_us: u64::from(p.seconds) * 1_000_000 + u64::from(p.microseconds),
            ip: p
                .data
                .get(ETHERNET..)
                .map(<[u8]>::to_vec)
                .unwrap_or_default(),
        }
    }
}

type Endpoint = (IpAddr, u16);
type Key = (Endpoint, Endpoint);

/// The length of the Ethernet header `DevicePacket::normalize_data` puts before every packet's IP header.
const ETHERNET: usize = 14;

struct Segment<'a> {
    src: IpAddr,
    dst: IpAddr,
    proto: u8,
    l4: &'a [u8],
}

fn segment(ip: &[u8]) -> Option<Segment<'_>> {
    match ip.first()? >> 4 {
        4 => {
            let ihl = usize::from(ip[0] & 0x0f) * 4;
            let total = usize::from(u16::from_be_bytes([*ip.get(2)?, *ip.get(3)?]));
            let fragment = u16::from_be_bytes([*ip.get(6)?, *ip.get(7)?]) & 0x1fff;
            if ihl < 20 || fragment != 0 {
                return None;
            }
            let end = total.clamp(ihl, ip.len());
            Some(Segment {
                src: IpAddr::V4(Ipv4Addr::from(<[u8; 4]>::try_from(ip.get(12..16)?).ok()?)),
                dst: IpAddr::V4(Ipv4Addr::from(<[u8; 4]>::try_from(ip.get(16..20)?).ok()?)),
                proto: ip[9],
                l4: ip.get(ihl..end)?,
            })
        }
        6 => {
            let len = usize::from(u16::from_be_bytes([*ip.get(4)?, *ip.get(5)?]));
            let end = (40 + len).min(ip.len());
            Some(Segment {
                src: IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(ip.get(8..24)?).ok()?)),
                dst: IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(ip.get(24..40)?).ok()?)),
                proto: ip[6],
                l4: ip.get(40..end)?,
            })
        }
        _ => None,
    }
}

const TCP: u8 = 6;
const UDP: u8 = 17;
const SYN: u8 = 0x02;
const ACK: u8 = 0x10;
const FIN: u8 = 0x01;
const RST: u8 = 0x04;

struct Tcp<'a> {
    sport: u16,
    dport: u16,
    flags: u8,
    payload: &'a [u8],
}

fn tcp(l4: &[u8]) -> Option<Tcp<'_>> {
    let offset = usize::from(*l4.get(12)? >> 4) * 4;
    Some(Tcp {
        sport: u16::from_be_bytes([l4[0], l4[1]]),
        dport: u16::from_be_bytes([l4[2], l4[3]]),
        flags: l4[13],
        payload: l4.get(offset..)?,
    })
}

/// The server name of a TLS ClientHello that starts `payload`, when it is there.
fn server_name(payload: &[u8]) -> Option<String> {
    if payload.len() < 6 || payload[0] != 0x16 || payload[1] != 0x03 || payload[5] != 0x01 {
        return None;
    }
    let mut at = 5 + 4 + 2 + 32;
    let skip = |at: &mut usize, width: usize| -> Option<()> {
        let n = match width {
            1 => usize::from(*payload.get(*at)?),
            _ => usize::from(u16::from_be_bytes([
                *payload.get(*at)?,
                *payload.get(*at + 1)?,
            ])),
        };
        *at += width + n;
        Some(())
    };
    skip(&mut at, 1)?;
    skip(&mut at, 2)?;
    skip(&mut at, 1)?;
    let extensions = usize::from(u16::from_be_bytes([
        *payload.get(at)?,
        *payload.get(at + 1)?,
    ]));
    at += 2;
    let end = (at + extensions).min(payload.len());
    while at + 4 <= end {
        let kind = u16::from_be_bytes([payload[at], payload[at + 1]]);
        let len = usize::from(u16::from_be_bytes([payload[at + 2], payload[at + 3]]));
        at += 4;
        if kind == 0 {
            let list = payload.get(at..(at + len).min(payload.len()))?;
            if list.len() >= 5 && list[2] == 0 {
                let n = usize::from(u16::from_be_bytes([list[3], list[4]]));
                let name = list.get(5..5 + n)?;
                return std::str::from_utf8(name)
                    .ok()
                    .filter(|n| {
                        !n.is_empty() && n.chars().all(|c| c.is_ascii_graphic() && c != '/')
                    })
                    .map(str::to_ascii_lowercase);
            }
            return None;
        }
        at += len;
    }
    None
}

/// The method, target and `Host` header of a cleartext HTTP/1.x request that starts `payload`.
fn http_request(payload: &[u8]) -> Option<(String, String, Option<String>)> {
    const METHODS: [&str; 7] = ["GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS"];
    let head = &payload[..payload.len().min(1024)];
    let text = String::from_utf8_lossy(head);
    let mut lines = text.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let method = first.next()?;
    let target = first.next()?;
    if !METHODS.contains(&method) || !target.starts_with('/') {
        return None;
    }
    let host = lines
        .find_map(|l| {
            l.get(..5)
                .filter(|p| p.eq_ignore_ascii_case("host:"))
                .map(|_| l[5..].trim().to_string())
        })
        .filter(|h| !h.is_empty());
    Some((method.to_string(), target.to_string(), host))
}

/// The status of a cleartext HTTP/1.x response that starts `payload`.
fn http_status(payload: &[u8]) -> Option<u16> {
    let rest = payload.strip_prefix(b"HTTP/1.")?;
    let digits = rest.get(2..5)?;
    std::str::from_utf8(digits).ok()?.parse().ok()
}

/// The names a DNS response answers, as `(address, name asked)`.
fn dns_answers(dns: &[u8]) -> Vec<(IpAddr, String)> {
    fn name(dns: &[u8], mut at: usize) -> Option<(String, usize)> {
        let mut out = String::new();
        let mut end = None;
        for _ in 0..32 {
            let len = usize::from(*dns.get(at)?);
            if len == 0 {
                return Some((out, end.unwrap_or(at + 1)));
            }
            if len & 0xc0 == 0xc0 {
                end.get_or_insert(at + 2);
                at = (len & 0x3f) << 8 | usize::from(*dns.get(at + 1)?);
                continue;
            }
            let label = dns.get(at + 1..at + 1 + len)?;
            if !out.is_empty() {
                out.push('.');
            }
            out.push_str(std::str::from_utf8(label).ok()?);
            at += 1 + len;
        }
        None
    }
    let mut out = Vec::new();
    let (Some(flags), Some(questions), Some(answers)) = (dns.get(2), dns.get(4..6), dns.get(6..8))
    else {
        return out;
    };
    if flags & 0x80 == 0 {
        return out;
    }
    let (questions, answers) = (
        usize::from(u16::from_be_bytes([questions[0], questions[1]])),
        usize::from(u16::from_be_bytes([answers[0], answers[1]])),
    );
    let mut at = 12;
    let mut asked = String::new();
    for i in 0..questions {
        let Some((n, next)) = name(dns, at) else {
            return out;
        };
        if i == 0 {
            asked = n.to_ascii_lowercase();
        }
        at = next + 4;
    }
    for _ in 0..answers {
        let Some((_, next)) = name(dns, at) else {
            return out;
        };
        let (Some(kind), Some(len)) = (dns.get(next..next + 2), dns.get(next + 8..next + 10))
        else {
            return out;
        };
        let len = usize::from(u16::from_be_bytes([len[0], len[1]]));
        let data = dns.get(next + 10..next + 10 + len);
        match (u16::from_be_bytes([kind[0], kind[1]]), data) {
            (1, Some(d)) if d.len() == 4 => out.push((
                IpAddr::V4(Ipv4Addr::new(d[0], d[1], d[2], d[3])),
                asked.clone(),
            )),
            (28, Some(d)) if d.len() == 16 => out.push((
                IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(d).unwrap_or_default())),
                asked.clone(),
            )),
            _ => {}
        }
        at = next + 10 + len;
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Unknown,
    Tls,
    Http,
}

struct Flow {
    id: String,
    server: Endpoint,
    kind: Kind,
    name: Option<String>,
    began_us: u64,
    began: Instant,
    seen: Instant,
    last_us: u64,
    connected: bool,
    answered: bool,
    sent_data: bool,
    done: bool,
    bytes: u64,
    /// The cleartext request waiting for its status: its id and when it was sent.
    pending: Option<(String, u64)>,
    requests: u32,
    /// The encrypted exchange that is going on: its id, when it began and how many bytes the flow had carried before it.
    open: Option<(String, u64, u64)>,
    exchanges: u32,
}

/// Follows the flows of one app.
pub struct Flows {
    exe: String,
    log: Arc<Requests>,
    flows: HashMap<Key, Flow>,
    names: HashMap<IpAddr, String>,
}

impl Flows {
    /// For the app whose process is named `exe`.
    pub fn new(exe: &str, log: Arc<Requests>) -> Flows {
        Flows {
            exe: exe.to_string(),
            log,
            flows: HashMap::new(),
            names: HashMap::new(),
        }
    }

    /// Whether a process name is the app's. pcapd cuts names at 15 characters.
    fn is_app(&self, comm: &str) -> bool {
        !comm.is_empty() && (comm == self.exe || (comm.len() >= 15 && self.exe.starts_with(comm)))
    }

    /// A packet is the app's when the process it acted for is the app; a packet that names no such process is the
    /// sender's own.
    fn ours(&self, p: &Packet) -> bool {
        if p.ecomm.is_empty() {
            self.is_app(&p.comm)
        } else {
            self.is_app(&p.ecomm)
        }
    }

    fn display(&self, flow: &Flow, port_shown: bool) -> String {
        let host = flow.name.clone().unwrap_or_else(|| match flow.server.0 {
            IpAddr::V6(ip) => format!("[{ip}]"),
            ip => ip.to_string(),
        });
        if port_shown {
            format!("{host}:{}", flow.server.1)
        } else {
            host
        }
    }

    /// Reads one packet. Everything not the app's is dropped here.
    pub fn feed(&mut self, p: &Packet, now: Instant) {
        if !self.ours(p) {
            return;
        }
        let Some(seg) = segment(&p.ip) else {
            return;
        };
        match seg.proto {
            UDP => {
                if seg.l4.len() > 8 && u16::from_be_bytes([seg.l4[0], seg.l4[1]]) == 53 {
                    for (ip, name) in dns_answers(&seg.l4[8..]) {
                        if self.names.len() >= NAMES {
                            self.names.clear();
                        }
                        self.names.insert(ip, name);
                    }
                }
            }
            TCP => {
                if let Some(t) = tcp(seg.l4) {
                    self.tcp(&seg, &t, p.at_us, now);
                }
            }
            _ => {}
        }
    }

    /// A connection of the app begins: at its SYN, or, when the capture missed the SYN, at its first request.
    fn open(&mut self, from: Endpoint, to: Endpoint, at_us: u64, now: Instant, midway: bool) {
        let id = format!("tcp{}", FLOWS.fetch_add(1, Ordering::Relaxed));
        let flow = Flow {
            id: id.clone(),
            server: to,
            kind: Kind::Unknown,
            name: self.names.get(&to.0).cloned(),
            began_us: at_us,
            began: now,
            seen: now,
            last_us: at_us,
            connected: midway,
            answered: false,
            sent_data: false,
            done: false,
            bytes: 0,
            pending: None,
            requests: 0,
            open: None,
            exchanges: 0,
        };
        let shown = self.display(&flow, to.1 != 443 && to.1 != 80);
        let scheme = if to.1 == 80 { "http" } else { "https" };
        self.log.began(
            &id,
            phonedriver_core::requests::CONNECTING,
            &format!("{scheme}://{shown}/…"),
            "",
        );
        self.flows.insert((from, to), flow);
    }

    fn tcp(&mut self, seg: &Segment<'_>, t: &Tcp<'_>, at_us: u64, now: Instant) {
        let from = (seg.src, t.sport);
        let to = (seg.dst, t.dport);
        let key = if self.flows.contains_key(&(from, to)) {
            Some((from, to))
        } else if self.flows.contains_key(&(to, from)) {
            Some((to, from))
        } else {
            None
        };
        let Some(key) = key else {
            let opening = t.flags & SYN != 0 && t.flags & ACK == 0;
            let midway = t.flags & SYN == 0
                && (http_request(t.payload).is_some() || server_name(t.payload).is_some());
            if opening || midway {
                self.open(from, to, at_us, now, midway);
                if midway {
                    self.tcp(seg, t, at_us, now);
                }
            }
            return;
        };
        let to_server = from == key.0;
        let Some(flow) = self.flows.get_mut(&key) else {
            return;
        };
        flow.seen = now;
        flow.last_us = at_us;
        flow.bytes += t.payload.len() as u64;
        if flow.done {
            return;
        }
        let began_us = flow
            .pending
            .as_ref()
            .map_or(flow.began_us, |(_, sent)| *sent);
        let since = Duration::from_micros(at_us.saturating_sub(began_us));
        let id = flow.id.clone();
        if t.flags & RST != 0 && !to_server {
            let outcome = Outcome::Lost(if flow.connected {
                Lost::Reset
            } else {
                Lost::Refused
            });
            let target = match flow.pending.take() {
                Some((id, _)) => Some(id),
                None if flow.kind == Kind::Tls => flow.open.take().map(|(id, ..)| id),
                None => Some(id),
            };
            flow.done = true;
            if let Some(id) = target {
                self.log.ended(&id, outcome, since);
            }
            return;
        }
        if t.flags & SYN != 0 {
            if !to_server {
                flow.connected = true;
            }
            return;
        }
        if !t.payload.is_empty() {
            if to_server {
                flow.sent_data = true;
                self.client_data(key, t.payload, at_us);
            } else {
                self.server_data(key, t.payload, at_us);
            }
        }
        if t.flags & (FIN | RST) != 0 {
            let Some(flow) = self.flows.get_mut(&key) else {
                return;
            };
            if flow.done {
                return;
            }
            flow.done = true;
            let silent = Outcome::Lost(if to_server {
                Lost::Abandoned
            } else {
                Lost::Closed
            });
            let open = flow.open.take();
            match (flow.pending.take(), flow.kind, flow.answered) {
                (Some((rid, _)), _, _) => self.log.ended(&rid, silent, since),
                (None, Kind::Http, _) => {}
                (None, Kind::Tls, _) if open.is_none() => {}
                (None, _, answered) => {
                    let (id, began_us, before) =
                        open.unwrap_or((flow.id.clone(), flow.began_us, 0));
                    let took = Duration::from_micros(at_us.saturating_sub(began_us));
                    if answered {
                        self.log
                            .ended(&id, Outcome::Opaque(flow.bytes - before), took);
                    } else {
                        self.log.ended(&id, silent, took);
                    }
                }
            }
        }
    }

    fn client_data(&mut self, key: Key, payload: &[u8], at_us: u64) {
        let Some(flow) = self.flows.get(&key) else {
            return;
        };
        let (id, kind) = (flow.id.clone(), flow.kind);
        if kind != Kind::Http
            && let Some(sni) = server_name(payload)
        {
            let flow = self.flows.get_mut(&key).expect("flow of the key");
            flow.kind = Kind::Tls;
            flow.name = Some(sni);
            flow.open = Some((id.clone(), flow.began_us, 0));
            let shown = self.display(&self.flows[&key], key.1.1 != 443);
            self.log
                .began(&id, "TLS", &format!("https://{shown}/…"), "");
            return;
        }
        if kind == Kind::Tls {
            let flow = self.flows.get_mut(&key).expect("flow of the key");
            if flow.open.is_none() && is_record(payload) {
                flow.exchanges += 1;
                let eid = format!("{}.{}", flow.id, flow.exchanges);
                flow.open = Some((eid.clone(), at_us, flow.bytes - payload.len() as u64));
                flow.answered = false;
                flow.sent_data = true;
                let shown = self.display(&self.flows[&key], key.1.1 != 443);
                self.log
                    .began(&eid, "TLS", &format!("https://{shown}/…"), "");
            }
            return;
        }
        if let Some((method, target, host)) = http_request(payload) {
            let shown = self.display(&self.flows[&key], key.1.1 != 80);
            let flow = self.flows.get_mut(&key).expect("flow of the key");
            flow.kind = Kind::Http;
            let (rid, began) = if flow.requests == 0 {
                (flow.id.clone(), flow.began_us)
            } else {
                (format!("{}.{}", flow.id, flow.requests), at_us)
            };
            flow.requests += 1;
            flow.pending = Some((rid.clone(), began));
            let authority = host.unwrap_or(shown);
            self.log
                .began(&rid, &method, &format!("http://{authority}{target}"), "");
        }
    }

    fn server_data(&mut self, key: Key, payload: &[u8], at_us: u64) {
        let Some(flow) = self.flows.get_mut(&key) else {
            return;
        };
        flow.answered = true;
        match flow.kind {
            Kind::Http => {
                if let (Some(status), Some((rid, began))) =
                    (http_status(payload), flow.pending.clone())
                {
                    flow.pending = None;
                    self.log.ended(
                        &rid,
                        Outcome::Status(status),
                        Duration::from_micros(at_us.saturating_sub(began)),
                    );
                }
            }
            _ => {
                if payload.len() >= 7
                    && payload[0] == 0x15
                    && payload[1] == 0x03
                    && !matches!(payload[6], 0 | 90)
                    && let Some((id, began_us, _)) = flow.open.take()
                {
                    flow.done = true;
                    let since = Duration::from_micros(at_us.saturating_sub(began_us));
                    self.log
                        .ended(&id, Outcome::Lost(Lost::Alert(payload[6])), since);
                }
            }
        }
    }

    /// Ends what time has ended: a connection nothing answered, a sent request nothing answered, and an answered
    /// exchange that went quiet.
    pub fn tick(&mut self, now: Instant) {
        for flow in self.flows.values_mut() {
            if flow.done {
                continue;
            }
            let idle = now.saturating_duration_since(flow.seen);
            let age = now.saturating_duration_since(flow.began);
            if !flow.connected && !flow.answered && age >= SYN_WAIT {
                flow.done = true;
                self.log.ended(&flow.id, Outcome::Lost(Lost::TimedOut), age);
            } else if flow.connected && flow.sent_data && !flow.answered && idle >= ANSWER_WAIT {
                flow.done = true;
                let id = flow.pending.take().map_or(flow.id.clone(), |(id, _)| id);
                self.log.ended(&id, Outcome::Lost(Lost::TimedOut), age);
            } else if flow.kind == Kind::Tls
                && flow.answered
                && idle >= QUIET
                && let Some((id, began_us, before)) = flow.open.take()
            {
                let took = Duration::from_micros(flow.last_us.saturating_sub(began_us));
                self.log
                    .ended(&id, Outcome::Opaque(flow.bytes - before), took);
            }
        }
        self.flows
            .retain(|_, f| !f.done || now.saturating_duration_since(f.seen) < QUIET * 30);
    }
}

/// A running capture of one app's packets; dropping it ends it.
pub struct Capture {
    tasks: [JoinHandle<()>; 2],
}

impl Drop for Capture {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

impl Capture {
    /// Ends the capture and waits until its tasks have let go of the phone's packet service, which serves one client at
    /// a time: a new capture opened before that can find it still taken.
    pub async fn stop(mut self) {
        for task in &self.tasks {
            task.abort();
        }
        for task in &mut self.tasks {
            let _ = task.await;
        }
    }

    /// Reads packets from `client` and keeps the flows of the app named `exe` in `log`.
    pub fn start(
        mut client: idevice::services::pcapd::PcapdClient,
        exe: &str,
        log: Arc<Requests>,
    ) -> Capture {
        let flows = Arc::new(Mutex::new(Flows::new(exe, log)));
        let reading = flows.clone();
        let read = tokio::spawn(async move {
            while let Ok(packet) = client.next_packet().await {
                let packet = Packet::from(packet);
                reading
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .feed(&packet, Instant::now());
            }
        });
        let tick = tokio::spawn(async move {
            let mut every = tokio::time::interval(Duration::from_millis(500));
            loop {
                every.tick().await;
                flows
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .tick(Instant::now());
            }
        });
        Capture {
            tasks: [read, tick],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    struct Held(Arc<std::sync::atomic::AtomicBool>);

    impl Drop for Held {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn a_stopped_capture_has_let_go_of_what_it_held_when_stop_returns() {
        let released = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let held = Held(released.clone());
        let read = tokio::spawn(async move {
            let _held = held;
            std::future::pending::<()>().await;
        });
        let tick = tokio::spawn(std::future::pending::<()>());
        tokio::task::yield_now().await;
        Capture {
            tasks: [read, tick],
        }
        .stop()
        .await;
        assert!(released.load(Ordering::SeqCst));
    }

    const FLOWS: &str = include_str!("../tests/fixtures/pcap/flows.json");

    fn packets(scenario: &str) -> Vec<Packet> {
        let all: Value = serde_json::from_str(FLOWS).unwrap();
        all[scenario]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| Packet {
                comm: p["comm"].as_str().unwrap().into(),
                ecomm: p["ecomm"].as_str().unwrap().into(),
                at_us: p["t_us"].as_u64().unwrap(),
                ip: (0..p["ip"].as_str().unwrap().len() / 2)
                    .map(|i| {
                        u8::from_str_radix(&p["ip"].as_str().unwrap()[2 * i..2 * i + 2], 16)
                            .unwrap()
                    })
                    .collect(),
            })
            .collect()
    }

    /// The lines of what `scenarios` read for the app `Testbed`, with the clock `later` after the last packet.
    fn run(scenarios: &[&str], later: Duration) -> Vec<String> {
        let log = Arc::new(Requests::default());
        let mut flows = Flows::new("Testbed", log.clone());
        let start = Instant::now();
        let began = tokio::time::Instant::now();
        for s in scenarios {
            for p in packets(s) {
                flows.feed(&p, start);
            }
        }
        flows.tick(start + later);
        let mut out: Vec<String> = log
            .since(began)
            .iter()
            .filter_map(|r| r.line(tokio::time::Instant::now()))
            .collect();
        out.sort();
        out
    }

    #[tokio::test]
    async fn a_second_capture_into_the_same_log_does_not_take_the_first_ones_rows() {
        let log = Arc::new(Requests::default());
        let start = Instant::now();
        let began = tokio::time::Instant::now();
        for scenario in ["http", "tls"] {
            let mut flows = Flows::new("Testbed", log.clone());
            for p in packets(scenario) {
                flows.feed(&p, start);
            }
        }
        let mut out: Vec<String> = log
            .since(began)
            .iter()
            .filter_map(|r| r.line(tokio::time::Instant::now()))
            .collect();
        out.sort();
        assert_eq!(
            out,
            [
                "GET shop.example:8080/api/orders 200 in 40 ms",
                "POST shop.example:8080/api/address?zip=… 422 in 8 ms",
                "TLS api.shop.example/… encrypted: status not visible, 4.8 kB in 320 ms"
            ],
            "{out:?}"
        );
    }

    #[tokio::test]
    async fn requests_on_a_connection_the_app_keeps_open_are_each_an_exchange_and_a_close_is_not() {
        let log = Arc::new(Requests::default());
        let mut flows = Flows::new("Testbed", log.clone());
        let start = Instant::now();
        let began = tokio::time::Instant::now();
        for p in packets("tls_reuse") {
            let now = start + Duration::from_micros(p.at_us);
            flows.tick(now);
            flows.feed(&p, now);
        }
        flows.tick(start + Duration::from_secs(12));
        let out: Vec<String> = log
            .since(began)
            .iter()
            .filter_map(|r| r.line(tokio::time::Instant::now()))
            .collect();
        assert_eq!(
            out,
            [
                "TLS api.shop.example/… encrypted: status not visible, 4.8 kB in 310 ms",
                "TLS api.shop.example/… encrypted: status not visible, 1.4 kB in 40 ms",
                "TLS api.shop.example/… encrypted: status not visible, 2.3 kB in 250 ms"
            ],
            "{out:?}"
        );
    }

    /// What the log says once the packets of `scenario` up to `upto_us` (on the phone's clock) have been read.
    fn said(scenario: &str, upto_us: u64) -> Vec<String> {
        let log = Arc::new(Requests::default());
        let mut flows = Flows::new("Testbed", log.clone());
        let start = Instant::now();
        let began = tokio::time::Instant::now();
        for p in packets(scenario).iter().filter(|p| p.at_us <= upto_us) {
            let now = start + Duration::from_micros(p.at_us);
            flows.tick(now);
            flows.feed(p, now);
        }
        log.since(began)
            .iter()
            .filter_map(|r| r.line(tokio::time::Instant::now()))
            .map(|l| match l.split_once(" still running after ") {
                Some((head, _)) => format!("{head} still running"),
                None => l,
            })
            .collect()
    }

    #[tokio::test]
    async fn a_connection_whose_request_is_not_read_yet_is_the_line_that_read_still_running_with_no_method()
     {
        assert_eq!(
            said("late_request", 500_000),
            ["TCP 203.0.113.7:8080/… still running"]
        );
        assert_eq!(
            said("late_request", u64::MAX),
            ["POST shop.example:8080/api/address 422 in 1.0 s"]
        );
    }

    #[tokio::test]
    async fn a_connection_whose_syn_the_capture_missed_is_taken_up_at_its_request() {
        assert_eq!(
            said("syn_missed", u64::MAX),
            ["POST shop.example:8080/api/address 422 in 7 ms"]
        );
    }

    #[tokio::test]
    async fn a_request_retried_on_a_new_connection_names_each_attempt() {
        assert_eq!(
            said("retry_on_a_new_connection", 3_006_000),
            [
                "GET shop.example:8080/api/orders 200 in 20 ms",
                "POST shop.example:8080/api/address closed by the server after 5 ms, no answer"
            ]
        );
        assert_eq!(
            said("retry_on_a_new_connection", 3_015_000),
            [
                "GET shop.example:8080/api/orders 200 in 20 ms",
                "POST shop.example:8080/api/address closed by the server after 5 ms, no answer",
                "POST shop.example:8080/api/address still running"
            ]
        );
        assert_eq!(
            said("retry_on_a_new_connection", 3_011_000)[2],
            "TCP 203.0.113.7:8080/… still running"
        );
    }

    #[tokio::test]
    async fn a_response_that_comes_after_the_line_was_made_is_a_running_request_then_its_status() {
        assert_eq!(
            said("late_response", 3_500_000),
            [
                "GET shop.example:8080/api/orders 200 in 20 ms",
                "POST shop.example:8080/api/address still running"
            ]
        );
        assert_eq!(
            said("late_response", u64::MAX),
            [
                "GET shop.example:8080/api/orders 200 in 20 ms",
                "POST shop.example:8080/api/address 422 in 1.2 s"
            ]
        );
    }

    #[tokio::test]
    async fn an_answer_that_comes_with_the_servers_close_is_its_status_not_a_close() {
        assert_eq!(
            said("answer_and_close_together", u64::MAX),
            [
                "GET shop.example:8080/api/orders 200 in 20 ms",
                "POST shop.example:8080/api/address 422 in 8 ms"
            ]
        );
    }

    #[tokio::test]
    async fn a_tls_flow_is_named_by_its_server_name_and_says_its_status_is_not_visible() {
        let out = run(&["tls"], Duration::from_secs(0));
        assert_eq!(
            out,
            ["TLS api.shop.example/… encrypted: status not visible, 4.8 kB in 320 ms"],
            "{out:?}"
        );
    }

    #[tokio::test]
    async fn a_cleartext_request_has_its_method_path_and_status_and_a_second_one_on_the_connection_is_its_own()
     {
        let out = run(&["http"], Duration::from_secs(0));
        assert_eq!(
            out,
            [
                "GET shop.example:8080/api/orders 200 in 40 ms",
                "POST shop.example:8080/api/address?zip=… 422 in 8 ms"
            ],
            "{out:?}"
        );
    }

    #[tokio::test]
    async fn a_refused_connection_a_silent_one_a_server_alert_and_a_reset_are_each_named() {
        assert_eq!(
            run(&["refused"], Duration::from_secs(0)),
            ["TCP 203.0.113.7/… refused in 3 ms"]
        );
        assert_eq!(
            run(&["timeout"], Duration::from_secs(11)),
            ["TCP 203.0.113.7/… timed out after 11.0 s"]
        );
        let waiting = run(&["timeout"], Duration::from_secs(2));
        assert!(
            waiting.len() == 1 && waiting[0].starts_with("TCP 203.0.113.7/… still running after "),
            "{waiting:?}"
        );
        assert_eq!(
            run(&["alert"], Duration::from_secs(0)),
            ["TLS old.example/… failed with TLS alert handshake_failure in 29 ms"]
        );
        assert_eq!(
            run(&["reset"], Duration::from_secs(0)),
            ["TLS api.shop.example/… reset in 80 ms"]
        );
    }

    #[tokio::test]
    async fn a_request_the_app_gives_up_on_and_one_the_server_closes_are_named_for_what_happened() {
        assert_eq!(
            run(&["abandon"], Duration::from_secs(0)),
            ["GET shop.example:8080/api/ping abandoned by the app after 4.0 s, no answer"]
        );
        assert_eq!(
            run(&["closed"], Duration::from_secs(0)),
            ["GET shop.example:8080/api/ping closed by the server after 70 ms, no answer"]
        );
    }

    #[tokio::test]
    async fn a_flow_of_another_app_is_not_read_and_leaves_no_name_behind() {
        let out = run(&["other"], Duration::from_secs(5));
        assert!(out.is_empty(), "{out:?}");
        let log = Arc::new(Requests::default());
        let mut flows = Flows::new("Testbed", log);
        for p in packets("other") {
            flows.feed(&p, Instant::now());
        }
        assert!(flows.flows.is_empty() && flows.names.is_empty());
    }

    #[tokio::test]
    async fn an_ipv6_flow_is_read_and_a_name_the_app_was_given_names_an_address_it_then_uses() {
        let out = run(&["v6"], Duration::from_secs(2));
        assert_eq!(
            out,
            ["TLS v6.shop.example/… encrypted: status not visible, 554 B in 40 ms"],
            "{out:?}"
        );
        let mut flows = Flows::new("Testbed", Arc::new(Requests::default()));
        for p in packets("tls").iter().take(1) {
            flows.feed(p, Instant::now());
        }
        assert_eq!(
            flows
                .names
                .get(&"203.0.113.7".parse().unwrap())
                .map(String::as_str),
            Some("api.shop.example")
        );
    }

    fn frame(iface: &str, pre: u32, comm: &str, ecomm: &str, data: &[u8]) -> Vec<u8> {
        let text = |s: &str, n: usize| {
            let mut v = s.as_bytes().to_vec();
            v.resize(n, 0);
            v
        };
        let mut out = Vec::new();
        out.extend(95u32.to_be_bytes());
        out.push(2);
        out.extend((data.len() as u32).to_be_bytes());
        out.push(6);
        out.extend(0u16.to_be_bytes());
        out.push(1);
        out.extend(2u32.to_be_bytes());
        out.extend(pre.to_be_bytes());
        out.extend(0u32.to_be_bytes());
        out.extend(text(iface, 16));
        out.extend(321u32.to_le_bytes());
        out.extend(text(comm, 17));
        out.extend(0u32.to_be_bytes());
        out.extend(321u32.to_le_bytes());
        out.extend(text(ecomm, 17));
        out.extend(1_700_000_000u32.to_be_bytes());
        out.extend(250_000u32.to_be_bytes());
        assert_eq!(out.len(), 95);
        out.extend(data);
        out
    }

    #[test]
    fn a_packet_as_pcapd_sends_it_becomes_the_ip_bytes_with_its_processes_and_time() {
        let ip = packets("http")[0].ip.clone();
        let mut ethernet = vec![0xaa; 12];
        ethernet.extend([0x08, 0x00]);
        ethernet.extend(&ip);
        let mut cellular = vec![0, 0, 0, 2];
        cellular.extend(&ip);
        for (iface, pre, data) in [
            ("en0", 14, ethernet),
            ("pdp_ip0", 4, cellular),
            ("lo0", 0, ip.clone()),
        ] {
            let raw = frame(iface, pre, "mDNSResponder", "Testbed", &data);
            let mut device = idevice::services::pcapd::DevicePacket::from_vec(&raw).unwrap();
            device.normalize_data();
            let packet = Packet::from(device);
            assert_eq!(packet.ip, ip, "{iface}");
            assert_eq!(
                (packet.comm.as_str(), packet.ecomm.as_str()),
                ("mDNSResponder", "Testbed")
            );
            assert_eq!(packet.at_us, 1_700_000_000_250_000);
        }
    }

    #[test]
    fn a_process_name_cut_at_fifteen_characters_is_still_the_app() {
        let flows = Flows::new("ExampleLongAppNameX", Arc::new(Requests::default()));
        assert!(flows.is_app("ExampleLongAppN"));
        assert!(!flows.is_app("Example"));
        assert!(!flows.is_app(""));
    }
}
