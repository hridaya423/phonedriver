//! The agent machine's end of a link to one host: one process (ssh) carrying many channels (decision D405), kept up
//! until `down`, and brought back with a growing wait after a drop it saw (decision D409).

use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::time::timeout;

use super::config::Host;
use super::frame::Frame;
use crate::wire::VERSION;

const CONNECT_WAIT: Duration = Duration::from_secs(12);
const HELLO_WAIT: Duration = Duration::from_secs(15);
const BACKOFF_FIRST: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(30);
/// Control frames (lines, opens, closes) waiting for the ssh process. A link slower than its callers makes a call fail
/// as backed up rather than the queue growing until the daemon runs out of memory (decision D1164).
const QUEUE: usize = 256;
/// A file's chunks waiting for the ssh process, in a queue of their own that the writer empties only when no control
/// frame waits: a file of any size holds up a call by one chunk at most and never fills the control queue.
const BULK: usize = 64;

/// The two queues into the ssh process.
#[derive(Clone)]
struct Writer {
    control: mpsc::Sender<Frame>,
    bulk: mpsc::Sender<Frame>,
}

/// What a connect gives: both ends of the stream to the host's bridge, what the process said on stderr, and whatever
/// keeps the process alive.
pub struct Transport {
    pub read: Box<dyn AsyncRead + Send + Unpin>,
    pub write: Box<dyn AsyncWrite + Send + Unpin>,
    pub stderr: Arc<Mutex<Vec<String>>>,
    pub keep: Box<dyn Send>,
}

pub type Connect =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<Transport, String>> + Send>> + Send + Sync>;

#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    Line(String),
    Closed(String),
    Data(Vec<u8>, bool),
    Stored(String),
}

pub type Events = mpsc::UnboundedSender<(String, Incoming)>;

#[derive(Debug, Clone, PartialEq)]
pub enum State {
    Idle,
    Up { version: String, since: Instant },
    Down { why: String, since: Instant },
    Closed,
}

struct Inner {
    name: String,
    dest: String,
    connect: Connect,
    state: Mutex<State>,
    writer: Mutex<Option<Writer>>,
    channels: Mutex<HashMap<u32, (String, Events)>>,
    tasks: Mutex<Vec<tokio::task::AbortHandle>>,
    next: AtomicU32,
    generation: AtomicU64,
    attempt: tokio::sync::Mutex<()>,
    reconnecting: AtomicBool,
    reconnects: AtomicU32,
}

#[derive(Clone)]
pub struct Link(Arc<Inner>);

pub struct Status {
    pub state: State,
    pub channels: usize,
    pub reconnects: u32,
}

/// One connection to the host's daemon, carried by the link. Dropping it closes it.
pub struct Chan {
    id: u32,
    link: Link,
}

impl Chan {
    pub fn send(&self, line: String) -> Result<(), String> {
        self.link.send(Frame::Line(self.id, line))
    }
}

impl Drop for Chan {
    fn drop(&mut self) {
        self.link.lock_channels().remove(&self.id);
        let close = Frame::Close(self.id, None);
        let Err(mpsc::error::TrySendError::Full(close)) = self.link.try_send(close) else {
            return;
        };
        if let (Some(writer), Ok(rt)) = (self.link.writer(), tokio::runtime::Handle::try_current())
        {
            rt.spawn(async move {
                let _ = writer.control.send(close).await;
            });
        }
    }
}

impl Link {
    pub fn new(name: &str, dest: &str, connect: Connect) -> Link {
        Link(Arc::new(Inner {
            name: name.into(),
            dest: dest.into(),
            connect,
            state: Mutex::new(State::Idle),
            writer: Mutex::new(None),
            channels: Mutex::new(HashMap::new()),
            tasks: Mutex::new(Vec::new()),
            next: AtomicU32::new(0),
            generation: AtomicU64::new(0),
            attempt: tokio::sync::Mutex::new(()),
            reconnecting: AtomicBool::new(false),
            reconnects: AtomicU32::new(0),
        }))
    }

    pub fn name(&self) -> &str {
        &self.0.name
    }

    pub fn dest(&self) -> &str {
        &self.0.dest
    }

    pub fn status(&self) -> Status {
        Status {
            state: self.state(),
            channels: self.lock_channels().len(),
            reconnects: self.0.reconnects.load(Ordering::SeqCst),
        }
    }

    pub fn state(&self) -> State {
        self.0
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn set(&self, state: State) {
        *self.0.state.lock().unwrap_or_else(|e| e.into_inner()) = state;
    }

    fn lock_channels(&self) -> std::sync::MutexGuard<'_, HashMap<u32, (String, Events)>> {
        self.0.channels.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn writer(&self) -> Option<Writer> {
        self.0
            .writer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn try_send(&self, frame: Frame) -> Result<(), mpsc::error::TrySendError<Frame>> {
        match self.writer() {
            Some(w) => w.control.try_send(frame),
            None => Err(mpsc::error::TrySendError::Closed(frame)),
        }
    }

    fn send(&self, frame: Frame) -> Result<(), String> {
        match self.try_send(frame) {
            Ok(()) => Ok(()),
            Err(mpsc::error::TrySendError::Full(_)) => Err(format!(
                "the link to {} is backed up: {QUEUE} frames wait for ssh to take them",
                self.0.name
            )),
            Err(mpsc::error::TrySendError::Closed(_)) if self.writer().is_some() => {
                Err(format!("the link to {} is closing", self.0.name))
            }
            Err(mpsc::error::TrySendError::Closed(_)) => Err(self.down_message()),
        }
    }

    /// A file's chunk, waiting for room in the bulk queue: a slow link holds a file up rather than failing it.
    async fn send_chunk(&self, frame: Frame) -> Result<(), String> {
        let Some(writer) = self.writer() else {
            return Err(self.down_message());
        };
        writer
            .bulk
            .send(frame)
            .await
            .map_err(|_| format!("the link to {} is closing", self.0.name))
    }

    /// What a call is told when the host cannot be reached: what happened and what to run.
    pub fn down_message(&self) -> String {
        let name = &self.0.name;
        match self.state() {
            State::Down { why, .. } => format!(
                "host {name} is down: {why}. phonedriver reconnects by itself; to see why ssh fails, run `ssh {}`, and `phonedriver farm status` shows each host",
                self.0.dest
            ),
            State::Closed => format!("the link to {name} is closed: run `phonedriver farm up`"),
            _ => format!("the link to {name} is not up: run `phonedriver farm up`"),
        }
    }

    /// Connects, checks the host runs this version, and starts carrying frames. Its error is what to tell the person.
    pub async fn start(&self) -> Result<String, String> {
        let _turn = self.0.attempt.lock().await;
        self.establish().await
    }

    async fn establish(&self) -> Result<String, String> {
        let epoch = self.0.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let result = self.connect_once(epoch).await;
        if let Err(why) = &result {
            self.set(State::Down {
                why: why.clone(),
                since: Instant::now(),
            });
        }
        result
    }

    async fn connect_once(&self, epoch: u64) -> Result<String, String> {
        let name = &self.0.name;
        let transport = timeout(CONNECT_WAIT, (self.0.connect)())
            .await
            .map_err(|_| {
                format!(
                    "ssh to {} did not connect within {} s",
                    self.0.dest,
                    CONNECT_WAIT.as_secs()
                )
            })??;
        let Transport {
            read,
            write,
            stderr,
            keep,
        } = transport;
        let mut lines = BufReader::new(read).lines();
        let version = timeout(HELLO_WAIT, async {
            let mut noise = Vec::new();
            loop {
                match lines.next_line().await {
                    Ok(Some(line)) => match Frame::decode(&line) {
                        Ok(Frame::Hello { version }) => return Ok(version),
                        _ => noise.push(line),
                    },
                    _ => return Err(ended(&self.0.dest, &stderr, &noise, name).await),
                }
            }
        })
        .await
        .map_err(|_| {
            format!(
                "{} did not answer within {} s; run `ssh {}` to see what it says",
                self.0.dest,
                HELLO_WAIT.as_secs(),
                self.0.dest
            )
        })??;
        if version != VERSION {
            return Err(format!(
                "phonedriver on {name} is {version} and this machine runs {VERSION}: both machines must run the same version, so update whichever is older, then run `phonedriver farm up` again"
            ));
        }
        let (control, mut controls) = mpsc::channel::<Frame>(QUEUE);
        let (bulk, mut chunks) = mpsc::channel::<Frame>(BULK);
        let mut write = write;
        let writer = tokio::spawn(async move {
            loop {
                let frame = tokio::select! {
                    biased;
                    Some(frame) = controls.recv() => frame,
                    Some(frame) = chunks.recv() => frame,
                    else => break,
                };
                if write
                    .write_all(format!("{}\n", frame.encode()).as_bytes())
                    .await
                    .is_err()
                    || write.flush().await.is_err()
                {
                    break;
                }
            }
        });
        let me = self.clone();
        let reader = tokio::spawn(async move {
            let _keep = keep;
            let why = loop {
                match lines.next_line().await {
                    Ok(Some(line)) => me.dispatch(&line),
                    Ok(None) => break ended(&me.0.dest, &stderr, &[], &me.0.name).await,
                    Err(e) => break format!("the ssh stream to {} failed: {e}", me.0.dest),
                }
            };
            me.dropped(epoch, why);
        });
        *self.0.writer.lock().unwrap_or_else(|e| e.into_inner()) = Some(Writer { control, bulk });
        *self.0.tasks.lock().unwrap_or_else(|e| e.into_inner()) =
            vec![writer.abort_handle(), reader.abort_handle()];
        self.set(State::Up {
            version: version.clone(),
            since: Instant::now(),
        });
        Ok(version)
    }

    fn dispatch(&self, line: &str) {
        let (ch, incoming) = match Frame::decode(line) {
            Ok(Frame::Line(ch, text)) => (ch, Incoming::Line(text)),
            Ok(Frame::Data(ch, bytes, eof)) => (ch, Incoming::Data(bytes, eof)),
            Ok(Frame::Stored(ch, path)) => (ch, Incoming::Stored(path)),
            Ok(Frame::Close(ch, why)) => {
                let removed = self.lock_channels().remove(&ch);
                if let Some((tag, to)) = removed {
                    let _ = to.send((
                        tag,
                        Incoming::Closed(why.unwrap_or_else(|| "the host closed it".into())),
                    ));
                }
                return;
            }
            _ => return,
        };
        if let Some((tag, to)) = self.lock_channels().get(&ch) {
            let _ = to.send((tag.clone(), incoming));
        }
    }

    fn dropped(&self, epoch: u64, why: String) {
        if self.0.generation.load(Ordering::SeqCst) != epoch {
            return;
        }
        {
            let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
            if *state == State::Closed {
                return;
            }
            *state = State::Down {
                why: why.clone(),
                since: Instant::now(),
            };
        }
        *self.0.writer.lock().unwrap_or_else(|e| e.into_inner()) = None;
        for (_, (tag, to)) in self.lock_channels().drain() {
            let _ = to.send((tag, Incoming::Closed(why.clone())));
        }
        self.reconnect_later();
    }

    fn reconnect_later(&self) {
        if self.0.reconnecting.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            let mut wait = BACKOFF_FIRST;
            loop {
                tokio::time::sleep(wait).await;
                let _turn = me.0.attempt.lock().await;
                match me.state() {
                    State::Up { .. } | State::Closed => break,
                    _ => {}
                }
                me.0.reconnects.fetch_add(1, Ordering::SeqCst);
                if me.establish().await.is_ok() {
                    break;
                }
                wait = (wait * 2).min(BACKOFF_MAX);
            }
            me.0.reconnecting.store(false, Ordering::SeqCst);
        });
    }

    /// Opens a connection to the host's daemon. A link that is down is tried once more first, so the call that finds it
    /// down either goes through or says why not.
    pub async fn open(&self, tag: &str, events: Events) -> Result<Chan, String> {
        if !matches!(self.state(), State::Up { .. }) {
            let _turn = self.0.attempt.lock().await;
            match self.state() {
                State::Up { .. } => {}
                State::Closed | State::Idle => return Err(self.down_message()),
                State::Down { .. } => {
                    if self.establish().await.is_err() {
                        return Err(self.down_message());
                    }
                }
            }
        }
        let id = self.0.next.fetch_add(1, Ordering::SeqCst) + 1;
        self.lock_channels().insert(id, (tag.to_string(), events));
        if let Err(e) = self.send(Frame::Open(id)) {
            self.lock_channels().remove(&id);
            return Err(e);
        }
        Ok(Chan {
            id,
            link: self.clone(),
        })
    }

    fn begin(&self) -> Result<(u32, mpsc::UnboundedReceiver<(String, Incoming)>), String> {
        if !matches!(self.state(), State::Up { .. }) {
            return Err(self.down_message());
        }
        let (tx, rx) = mpsc::unbounded_channel();
        let id = self.0.next.fetch_add(1, Ordering::SeqCst) + 1;
        self.lock_channels().insert(id, ("file".into(), tx));
        Ok((id, rx))
    }

    fn end(&self, id: u32) {
        self.lock_channels().remove(&id);
    }

    /// A new folder on the host, under its `tmp`, for files that cross the link.
    pub async fn stage(&self) -> Result<String, String> {
        let (id, mut rx) = self.begin()?;
        let sent = self.send(Frame::Stage(id));
        let answer = match sent {
            Ok(()) => match rx.recv().await {
                Some((_, Incoming::Stored(dir))) => Ok(dir),
                Some((_, Incoming::Closed(why))) => Err(why),
                _ => Err("the link closed".into()),
            },
            Err(e) => Err(e),
        };
        self.end(id);
        answer.map_err(|why| format!("host {}: {why}", self.0.name))
    }

    /// Copies the file at `from` on the host, which must be under its `tmp`, to `to` here.
    pub async fn get(&self, from: &str, to: &Path) -> Result<u64, String> {
        let (id, mut rx) = self.begin()?;
        let name = &self.0.name;
        let result = async {
            self.send(Frame::Get(id, from.to_string()))?;
            let partial = to.with_extension("part");
            let mut file = tokio::fs::File::create(&partial)
                .await
                .map_err(|e| format!("cannot write {}: {e}", to.display()))?;
            let mut size = 0u64;
            loop {
                match rx.recv().await {
                    Some((_, Incoming::Data(bytes, eof))) => {
                        size += bytes.len() as u64;
                        file.write_all(&bytes)
                            .await
                            .map_err(|e| format!("cannot write {}: {e}", to.display()))?;
                        if eof {
                            break;
                        }
                    }
                    Some((_, Incoming::Closed(why))) => {
                        let _ = tokio::fs::remove_file(&partial).await;
                        return Err(why);
                    }
                    _ => {
                        let _ = tokio::fs::remove_file(&partial).await;
                        return Err("the link closed".into());
                    }
                }
            }
            file.flush().await.map_err(|e| e.to_string())?;
            drop(file);
            tokio::fs::rename(&partial, to)
                .await
                .map_err(|e| format!("cannot write {}: {e}", to.display()))?;
            Ok(size)
        }
        .await;
        self.end(id);
        result.map_err(|why| format!("host {name}: {why}"))
    }

    /// Copies the file `from` here to `to` on the host, which must be under a folder `stage` made.
    pub async fn put(&self, from: &Path, to: &str) -> Result<(), String> {
        let size = std::fs::metadata(from)
            .map_err(|e| format!("cannot read {}: {e}", from.display()))?
            .len();
        if size > super::bridge::MAX_FILE {
            return Err(super::bridge::too_big(size));
        }
        let (id, mut rx) = self.begin()?;
        let name = &self.0.name;
        let result = async {
            use tokio::io::AsyncReadExt;
            let mut file = tokio::fs::File::open(from)
                .await
                .map_err(|e| format!("cannot read {}: {e}", from.display()))?;
            self.send(Frame::Put(id, to.to_string()))?;
            let mut buf = vec![0u8; 48 * 1024];
            loop {
                let mut filled = 0;
                while filled < buf.len() {
                    let n = file
                        .read(&mut buf[filled..])
                        .await
                        .map_err(|e| e.to_string())?;
                    if n == 0 {
                        break;
                    }
                    filled += n;
                }
                let eof = filled < buf.len();
                self.send_chunk(Frame::Data(id, buf[..filled].to_vec(), eof))
                    .await?;
                if eof {
                    break;
                }
            }
            match rx.recv().await {
                Some((_, Incoming::Stored(_))) => Ok(()),
                Some((_, Incoming::Closed(why))) => Err(why),
                _ => Err("the link closed".to_string()),
            }
        }
        .await;
        self.end(id);
        result.map_err(|why| format!("host {name}: {why}"))
    }

    /// Removes a file the link put or fetched on the host, and its folder when `stage` made it and it is empty.
    pub fn remove(&self, path: &str) {
        let _ = self.send(Frame::Del(0, path.to_string()));
    }

    /// Ends the link for good: `down`.
    pub fn close(&self) {
        self.0.generation.fetch_add(1, Ordering::SeqCst);
        self.set(State::Closed);
        *self.0.writer.lock().unwrap_or_else(|e| e.into_inner()) = None;
        for task in self
            .0
            .tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
        {
            task.abort();
        }
        for (_, (tag, to)) in self.lock_channels().drain() {
            let _ = to.send((tag, Incoming::Closed("the link was closed".into())));
        }
    }
}

async fn ended(dest: &str, stderr: &Mutex<Vec<String>>, noise: &[String], name: &str) -> String {
    tokio::time::sleep(Duration::from_millis(200)).await;
    let all = stderr.lock().unwrap_or_else(|e| e.into_inner()).join("\n");
    if all.contains("unexpected argument '--stdio'")
        || all.contains("unrecognized option '--stdio'")
    {
        return format!(
            "phonedriver on {name} is too old for the farm (it does not know `daemon --stdio`): update it to {VERSION}, the version this machine runs, then run `phonedriver farm up` again"
        );
    }
    let lines: Vec<&str> = all
        .lines()
        .chain(noise.iter().map(String::as_str))
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        return format!("ssh to {dest} ended with no message; run `ssh {dest}` to see why");
    }
    let last = &lines[lines.len().saturating_sub(2)..];
    format!("ssh to {dest} ended: {}", last.join(" | "))
}

/// The ssh process for `host`: no terminal, no password prompt, a dead link noticed in about ten seconds. Its options
/// are for this one run, so no ssh configuration changes.
pub fn ssh(host: &Host) -> Connect {
    let dest = host.ssh.clone();
    let command = host.remote_command();
    Arc::new(move || {
        let dest = dest.clone();
        let command = command.clone();
        Box::pin(async move {
            use std::process::Stdio;
            let mut child = tokio::process::Command::new("ssh")
                .args([
                    "-T",
                    "-o",
                    "BatchMode=yes",
                    "-o",
                    "ConnectTimeout=8",
                    "-o",
                    "ServerAliveInterval=5",
                    "-o",
                    "ServerAliveCountMax=2",
                    "--",
                ])
                .arg(&dest)
                .arg(&command)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .map_err(|e| format!("cannot run ssh: {e}"))?;
            let (Some(write), Some(read), Some(err)) =
                (child.stdin.take(), child.stdout.take(), child.stderr.take())
            else {
                return Err("ssh gave no pipes".to_string());
            };
            let stderr = Arc::new(Mutex::new(Vec::<String>::new()));
            let kept = stderr.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(err).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let mut kept = kept.lock().unwrap_or_else(|e| e.into_inner());
                    if kept.len() == 12 {
                        kept.remove(0);
                    }
                    kept.push(line);
                }
            });
            Ok(Transport {
                read: Box::new(read),
                write: Box::new(write),
                stderr,
                keep: Box::new(child),
            })
        })
    })
}
