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
    to_daemon: mpsc::UnboundedSender<String>,
    _tasks: [Guard; 2],
}

/// Starts or finds the host's daemon, restarting one of another version as any client does, then serves stdin and stdout.
pub async fn run() -> Result<(), String> {
    crate::client::Client::connect_as("farm-link".into(), "farm")
        .await
        .map_err(|e| e.message())?;
    serve(
        tokio::io::stdin(),
        tokio::io::stdout(),
        socket::socket_path(),
    )
    .await
    .map_err(|e| e.to_string())
}

/// Serves the frames of `input` against the daemon listening at `daemon`, writing replies to `output`, until `input` ends.
pub async fn serve<R, W>(input: R, output: W, daemon: PathBuf) -> std::io::Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (out, mut queue) = mpsc::unbounded_channel::<Frame>();
    let mut writer = Guard(tokio::spawn(async move {
        let mut output = output;
        while let Some(frame) = queue.recv().await {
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
    let _ = out.send(Frame::Hello {
        version: VERSION.to_string(),
    });
    let mut channels: HashMap<u32, Channel> = HashMap::new();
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
                    let _ = out.send(Frame::Close(ch, Some(why)));
                }
            },
            Frame::Line(ch, line) => {
                if let Some(channel) = channels.get(&ch)
                    && channel.to_daemon.send(line).is_err()
                {
                    channels.remove(&ch);
                }
            }
            Frame::Close(ch, _) => {
                channels.remove(&ch);
            }
            Frame::Hello { .. } => {}
        }
    }
    drop(channels);
    drop(out);
    let _ = (&mut writer.0).await;
    Ok(())
}

async fn open(
    daemon: &Path,
    ch: u32,
    out: mpsc::UnboundedSender<Frame>,
) -> Result<Channel, String> {
    let stream = socket::connect(daemon).await.map_err(|e| {
        format!(
            "the daemon on this host is not answering at {}: {e}",
            daemon.display()
        )
    })?;
    let (read, mut write) = split(stream);
    let (to_daemon, mut from_link) = mpsc::unbounded_channel::<String>();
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
            if out.send(Frame::Line(ch, line)).is_err() {
                return;
            }
        }
        let _ = out.send(Frame::Close(
            ch,
            Some("the daemon on the host closed the connection".into()),
        ));
    }));
    Ok(Channel {
        to_daemon,
        _tasks: [sending, receiving],
    })
}
