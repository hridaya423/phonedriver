//! `phonedriver daemon --stdio`: the host's side of the link (decision D405).
//!
//! It is not a second daemon: two daemons on one device kill each other's on-device agent. It makes sure the host's own
//! daemon is running, then carries frames between stdin and stdout and one connection to that daemon's private socket
//! per channel. Everything the daemon says and is told passes unchanged, so the host's daemon cannot tell this from a
//! local client.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, split};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::frame::Frame;
use crate::daemon::socket;
use crate::wire::VERSION;

/// Sets what the host's config names in this process's environment, which the daemon it starts inherits.
#[allow(unsafe_code)]
pub fn apply_env(pairs: &[String]) -> Result<(), String> {
    for pair in pairs {
        let (key, value) = pair
            .split_once('=')
            .filter(|(k, _)| !k.is_empty())
            .ok_or_else(|| format!("--env takes NAME=VALUE, not {pair:?}"))?;
        unsafe { std::env::set_var(key, value) };
    }
    Ok(())
}

struct Guard(JoinHandle<()>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// One channel: the lines to send to the daemon, and the two tasks that carry them, ended with it.
struct Channel {
    to_daemon: mpsc::Sender<String>,
    _tasks: [Guard; 2],
}

/// Frames waiting for stdout, and lines waiting for one connection to the daemon: a slow link or a daemon that stops
/// reading holds up who sends, and is never queued without end (decision D1164).
const QUEUE: usize = 256;
/// A file's chunks waiting for stdout, behind every line: a file being fetched never holds up a reply by more than one
/// chunk.
const BULK: usize = 64;

/// Starts or finds the host's daemon, restarting one of another version as any client does, then serves stdin and stdout.
pub async fn run() -> Result<(), String> {
    crate::client::Client::connect_as("farm-link".into(), "farm")
        .await
        .map_err(|e| e.message())?;
    serve(
        tokio::io::stdin(),
        tokio::io::stdout(),
        socket::socket_path(),
        socket::home(),
    )
    .await
    .map_err(|e| e.to_string())
}

/// Serves the frames of `input` against the daemon listening at `daemon`, whose home is `home`, writing replies to
/// `output`, until `input` ends.
pub async fn serve<R, W>(input: R, output: W, daemon: PathBuf, home: PathBuf) -> std::io::Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let tmp = home.join("tmp");
    let (out, mut controls) = mpsc::channel::<Frame>(QUEUE);
    let (bulk, mut chunks) = mpsc::channel::<Frame>(BULK);
    let mut writer = Guard(tokio::spawn(async move {
        let mut output = output;
        loop {
            let frame = tokio::select! {
                biased;
                Some(frame) = controls.recv() => frame,
                Some(frame) = chunks.recv() => frame,
                else => break,
            };
            if output
                .write_all(format!("{}\n", frame.encode()).as_bytes())
                .await
                .is_err()
                || output.flush().await.is_err()
            {
                break;
            }
        }
    }));
    let _ = out
        .send(Frame::Hello {
            version: VERSION.to_string(),
        })
        .await;
    let mut channels: HashMap<u32, Channel> = HashMap::new();
    let mut uploads: HashMap<u32, Upload> = HashMap::new();
    let mut downloads: Vec<Guard> = Vec::new();
    let mut lines = BufReader::new(input).lines();
    while let Some(line) = lines.next_line().await? {
        let Ok(frame) = Frame::decode(&line) else {
            continue;
        };
        match frame {
            Frame::Open(ch) => match open(&daemon, ch, out.clone()).await {
                Ok(channel) => {
                    channels.insert(ch, channel);
                }
                Err(why) => {
                    let _ = out.send(Frame::Close(ch, Some(why))).await;
                }
            },
            Frame::Line(ch, line) => {
                let Some(channel) = channels.get(&ch) else {
                    continue;
                };
                match channel.to_daemon.try_send(as_human(line, &home).await) {
                    Ok(()) => {}
                    Err(mpsc::error::TrySendError::Closed(_)) => {
                        channels.remove(&ch);
                    }
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        channels.remove(&ch);
                        let why = format!(
                            "the daemon on this host left {QUEUE} lines of this connection unread, so it was closed"
                        );
                        let _ = out.send(Frame::Close(ch, Some(why))).await;
                    }
                }
            }
            Frame::Close(ch, _) => {
                channels.remove(&ch);
            }
            Frame::Stage(ch) => {
                let _ = out
                    .send(match stage(&tmp).await {
                        Ok(dir) => Frame::Stored(ch, dir),
                        Err(why) => Frame::Close(ch, Some(why)),
                    })
                    .await;
            }
            Frame::Get(ch, path) => {
                let (tmp, out, bulk) = (tmp.clone(), out.clone(), bulk.clone());
                downloads.retain(|d| !d.0.is_finished());
                downloads.push(Guard(tokio::spawn(async move {
                    if let Err(why) = send_file(&tmp, &path, ch, &bulk).await {
                        let _ = out.send(Frame::Close(ch, Some(why))).await;
                    }
                })));
            }
            Frame::Put(ch, path) => match create(&tmp, &path).await {
                Ok(file) => {
                    uploads.insert(
                        ch,
                        Upload {
                            file,
                            path,
                            size: 0,
                        },
                    );
                }
                Err(why) => {
                    let _ = out.send(Frame::Close(ch, Some(why))).await;
                }
            },
            Frame::Data(ch, bytes, eof) => {
                if let Some(upload) = uploads.get_mut(&ch) {
                    upload.size += bytes.len() as u64;
                    let written = if upload.size > MAX_FILE {
                        Err(too_big(upload.size))
                    } else {
                        upload
                            .file
                            .write_all(&bytes)
                            .await
                            .map_err(|e| e.to_string())
                    };
                    match written {
                        Ok(()) if eof => {
                            let done = uploads.remove(&ch).expect("present above");
                            let flushed = done.file.sync_all().await;
                            let _ = out
                                .send(match flushed {
                                    Ok(()) => Frame::Stored(ch, done.path),
                                    Err(e) => Frame::Close(ch, Some(e.to_string())),
                                })
                                .await;
                        }
                        Ok(()) => {}
                        Err(why) => {
                            if let Some(failed) = uploads.remove(&ch) {
                                let _ = tokio::fs::remove_file(&failed.path).await;
                            }
                            let _ = out.send(Frame::Close(ch, Some(why))).await;
                        }
                    }
                }
            }
            Frame::Del(_, path) => {
                if let Ok(inside) = within(&tmp, &path).await {
                    let _ = tokio::fs::remove_file(&inside).await;
                    if let Some(dir) = inside.parent()
                        && dir
                            .file_name()
                            .is_some_and(|n| n.to_string_lossy().starts_with(STAGE))
                    {
                        let _ = tokio::fs::remove_dir(dir).await;
                    }
                }
            }
            Frame::Hello { .. } | Frame::Stored(..) => {}
        }
    }
    drop(channels);
    drop(downloads);
    drop(out);
    drop(bulk);
    let _ = (&mut writer.0).await;
    Ok(())
}

async fn open(daemon: &Path, ch: u32, out: mpsc::Sender<Frame>) -> Result<Channel, String> {
    let stream = socket::connect(daemon).await.map_err(|e| {
        format!(
            "the daemon on this host is not answering at {}: {e}",
            daemon.display()
        )
    })?;
    let (read, mut write) = split(stream);
    let (to_daemon, mut from_link) = mpsc::channel::<String>(QUEUE);
    let sending = Guard(tokio::spawn(async move {
        while let Some(line) = from_link.recv().await {
            if write
                .write_all(format!("{}\n", line.trim_end()).as_bytes())
                .await
                .is_err()
            {
                break;
            }
        }
    }));
    let receiving = Guard(tokio::spawn(async move {
        let mut lines = BufReader::new(read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if out.send(Frame::Line(ch, line)).await.is_err() {
                return;
            }
        }
        let _ = out
            .send(Frame::Close(
                ch,
                Some("the daemon on the host closed the connection".into()),
            ))
            .await;
    }));
    Ok(Channel {
        to_daemon,
        _tasks: [sending, receiving],
    })
}

/// A request the agent machine's daemon marked as the live page's (`"human": true`) carries this host's own token
/// instead, read from the file its daemon keeps it in (decision D1160). A mark that cannot be honoured is dropped.
async fn as_human(line: String, home: &Path) -> String {
    if !line.contains("\"human\"") {
        return line;
    }
    let Ok(mut req) = serde_json::from_str::<serde_json::Value>(&line) else {
        return line;
    };
    let Some(params) = req.get_mut("params").and_then(|p| p.as_object_mut()) else {
        return line;
    };
    match params.remove("human") {
        Some(serde_json::Value::Bool(true)) => {
            if let Ok(token) = tokio::fs::read_to_string(crate::daemon::human::file(home)).await {
                params.insert("human".into(), token.trim().into());
            }
        }
        Some(other) => {
            params.insert("human".into(), other);
        }
        None => return line,
    }
    req.to_string()
}

const STAGE: &str = "farm-";
const CHUNK: usize = 48 * 1024;
pub const MAX_FILE: u64 = 256 * 1024 * 1024;

pub fn too_big(size: u64) -> String {
    format!(
        "a file over {} MB does not cross the link ({} MB)",
        MAX_FILE / 1_000_000,
        size / 1_000_000
    )
}

struct Upload {
    file: tokio::fs::File,
    path: String,
    size: u64,
}

/// `path` as a path under `tmp`, or why it is not: the link carries files only to and from the folder the host's daemon
/// keeps its own artifacts in.
async fn within(tmp: &Path, path: &str) -> Result<PathBuf, String> {
    let root = tokio::fs::canonicalize(tmp)
        .await
        .map_err(|_| "the host has no tmp folder yet".to_string())?;
    let wanted = Path::new(path);
    let (parent, name) = (wanted.parent(), wanted.file_name());
    let (Some(parent), Some(name)) = (parent, name) else {
        return Err(format!("{path} is not a file under the host's tmp folder"));
    };
    let parent = tokio::fs::canonicalize(parent)
        .await
        .map_err(|e| format!("{}: {e}", parent.display()))?;
    if !parent.starts_with(&root) {
        return Err(format!(
            "{path} is outside the host's tmp folder, which is all the link serves"
        ));
    }
    Ok(parent.join(name))
}

async fn stage(tmp: &Path) -> Result<String, String> {
    let dir = tmp.join(format!("{STAGE}{}", ulid::Ulid::generate()));
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| e.to_string())?;
    Ok(dir.display().to_string())
}

async fn create(tmp: &Path, path: &str) -> Result<tokio::fs::File, String> {
    let inside = within(tmp, path).await?;
    tokio::fs::File::create(&inside)
        .await
        .map_err(|e| e.to_string())
}

async fn send_file(
    tmp: &Path,
    path: &str,
    ch: u32,
    out: &mpsc::Sender<Frame>,
) -> Result<(), String> {
    use tokio::io::AsyncReadExt;
    let inside = within(tmp, path).await?;
    let mut file = tokio::fs::File::open(&inside)
        .await
        .map_err(|e| format!("{path}: {e}"))?;
    let size = file.metadata().await.map_err(|e| e.to_string())?.len();
    if size > MAX_FILE {
        return Err(too_big(size));
    }
    let mut buf = vec![0u8; CHUNK];
    loop {
        let mut filled = 0;
        while filled < CHUNK {
            let n = file
                .read(&mut buf[filled..])
                .await
                .map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        let eof = filled < CHUNK;
        if out
            .send(Frame::Data(ch, buf[..filled].to_vec(), eof))
            .await
            .is_err()
            || eof
        {
            return Ok(());
        }
    }
}
