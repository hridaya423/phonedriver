//! A client for the adb server protocol (architecture 6.1). No `adb` process per call.

use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use phonedriver_core::error::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::identity::Tether;

pub type Result<T> = std::result::Result<T, Error>;

/// How long the removal of a part that was not moved into place is waited for.
const PART_REMOVAL: Duration = Duration::from_secs(2);
const SYNC_CHUNK: usize = 64 * 1024;
/// adb's `MAX_PAYLOAD`: a shell v2 packet's length is read from the wire, and a longer one is not adb's.
const MAX_SHELL_PACKET: usize = 1024 * 1024;
/// How long adb, or the device behind it, may say nothing before an exchange is given up on. Observed on an API 37
/// emulator (2026-12-03): a `launch --restart` never finished and three later calls each waited 200 s behind it, and
/// a plain `adb shell am force-stop` there sat for over 10 minutes.
const QUIET_LIMIT: Duration = Duration::from_secs(60);
/// The limit for a command that says nothing until all of its work is done: `pm install`, an app's data unpacking.
pub(crate) const WORKS_QUIETLY: Duration = Duration::from_secs(300);

fn transport(detail: impl Into<String>) -> Error {
    Error::Transport {
        detail: detail.into(),
    }
}

fn not_run(program: &str, arg: &str, e: &std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::NotFound {
        return format!(
            "no adb server is running and no adb is installed (`{program}` is not on the PATH or in an Android SDK). Android needs adb from Google's Android platform-tools; iOS does not. Run `phonedriver doctor` in a terminal and it offers to download it, or install it yourself: `brew install --cask android-platform-tools` on macOS, `sudo apt install adb` on Debian or Ubuntu"
        );
    }
    format!("cannot run `{program} {arg}`: {e}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Server {
    /// `ADB_SERVER_SOCKET` named this address. A dead address is an error, never a reason to start a server.
    Remote,
    /// The default address. If it refuses, `program start-server` runs once.
    Local { program: String },
}

#[derive(Debug, Clone)]
pub struct Adb {
    addr: String,
    server: Server,
    quiet: Duration,
    tethered: Option<(String, Arc<Tether>)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceState {
    Device,
    Offline,
    Unauthorized,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdbDevice {
    pub serial: String,
    pub state: DeviceState,
    pub model: Option<String>,
    pub transport_id: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_code: i32,
}

impl ShellOutput {
    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellPacket {
    Stdout(Vec<u8>),
    Stderr(Vec<u8>),
    Exit(i32),
}

impl Adb {
    /// The server named by `ADB_SERVER_SOCKET` if set, else the default local server, started with the adb
    /// `avd::adb` finds (`home` holds a downloaded copy).
    pub fn from_env(home: &std::path::Path) -> Adb {
        match std::env::var("ADB_SERVER_SOCKET").ok() {
            Some(spec) => Adb::from_socket_spec(Some(&spec)),
            None => {
                let program = crate::avd::adb(&|k| std::env::var_os(k), home)
                    .map_or_else(|| "adb".to_string(), |p| p.to_string_lossy().into_owned());
                Adb::local("127.0.0.1:5037", &program)
            }
        }
    }

    pub fn from_socket_spec(spec: Option<&str>) -> Adb {
        match spec {
            Some(v) => Adb::with_addr(v.strip_prefix("tcp:").unwrap_or(v)),
            None => Adb::local("127.0.0.1:5037", "adb"),
        }
    }

    /// An explicit server address; a refused connection is reported, not repaired.
    pub fn with_addr(addr: &str) -> Adb {
        Adb {
            addr: addr.to_string(),
            server: Server::Remote,
            quiet: QUIET_LIMIT,
            tethered: None,
        }
    }

    /// True for the default server on this machine, false for one named by `ADB_SERVER_SOCKET`.
    pub fn is_local(&self) -> bool {
        matches!(self.server, Server::Local { .. })
    }

    pub fn local(addr: &str, adb_program: &str) -> Adb {
        Adb {
            addr: addr.to_string(),
            server: Server::Local {
                program: adb_program.to_string(),
            },
            quiet: QUIET_LIMIT,
            tethered: None,
        }
    }

    /// The same server, for exchanges that give up after `quiet` without an answer. The default is 60 s.
    /// This handle, opening nothing more on `connection` once `tether` has ended: whatever answers under that name
    /// then has not been shown to be the same device.
    pub fn while_tethered(mut self, connection: &str, tether: Arc<Tether>) -> Adb {
        self.tethered = Some((connection.to_string(), tether));
        self
    }

    pub fn answering_within(mut self, quiet: Duration) -> Adb {
        self.quiet = quiet;
        self
    }

    /// This client with at least the time a command that works in silence needs.
    pub(crate) fn for_quiet_work(&self) -> Adb {
        self.clone().answering_within(self.quiet.max(WORKS_QUIETLY))
    }

    /// `exchange` with the device, given up on when it outlasts the limit; `what` names it in the error.
    pub(crate) async fn device_answer<T>(
        &self,
        serial: &str,
        what: &str,
        exchange: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        tokio::time::timeout(self.quiet, exchange)
            .await
            .unwrap_or_else(|_| Err(self.quiet_spent(serial, what)))
    }

    /// What an exchange that outlasted the limit says, whether it was the whole of one or the rest of a stream's.
    fn quiet_spent(&self, serial: &str, what: &str) -> Error {
        transport(format!(
            "{serial} gave {what} no answer in {} s, so phonedriver gave up on it: the device may be stalled",
            self.quiet.as_secs_f64()
        ))
    }

    async fn server_answer<T>(
        &self,
        what: &str,
        exchange: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        tokio::time::timeout(self.quiet, exchange)
            .await
            .unwrap_or_else(|_| {
                Err(transport(format!(
                    "the adb server at {} gave {what} no answer in {} s, so phonedriver gave up on it: it may be stalled (`adb kill-server` ends it)",
                    self.addr,
                    self.quiet.as_secs_f64()
                )))
            })
    }

    pub fn addr(&self) -> &str {
        &self.addr
    }

    fn unreachable(&self, e: std::io::Error) -> Error {
        transport(format!(
            "cannot reach the adb server at {}: {e}. Start it with `adb start-server`, or check the SSH tunnel if ADB_SERVER_SOCKET is set",
            self.addr
        ))
    }

    async fn connect(&self) -> Result<TcpStream> {
        let first = TcpStream::connect(&self.addr).await;
        let stream = match (first, &self.server) {
            (Ok(s), _) => s,
            (Err(e), Server::Local { program })
                if e.kind() == std::io::ErrorKind::ConnectionRefused =>
            {
                tokio::process::Command::new(program)
                    .arg("start-server")
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .kill_on_drop(true)
                    .status()
                    .await
                    .map_err(|e| transport(not_run(program, "start-server", &e)))?;
                TcpStream::connect(&self.addr)
                    .await
                    .map_err(|e| self.unreachable(e))?
            }
            (Err(e), _) => return Err(self.unreachable(e)),
        };
        stream.set_nodelay(true).map_err(|e| self.unreachable(e))?;
        Ok(stream)
    }

    async fn request(&self, s: &mut TcpStream, payload: &str) -> Result<()> {
        let msg = format!("{:04x}{payload}", payload.len());
        s.write_all(msg.as_bytes())
            .await
            .map_err(|e| self.unreachable(e))?;
        let mut status = [0u8; 4];
        s.read_exact(&mut status)
            .await
            .map_err(|e| transport(format!("adb closed the connection during `{payload}`: {e}")))?;
        match &status {
            b"OKAY" => Ok(()),
            b"FAIL" => {
                let message = self.read_hex_prefixed(s).await?;
                Err(transport(format!(
                    "adb refused `{payload}`: {}",
                    String::from_utf8_lossy(&message)
                )))
            }
            other => Err(transport(format!(
                "adb answered `{payload}` with {other:?}"
            ))),
        }
    }

    async fn read_hex_prefixed(&self, s: &mut TcpStream) -> Result<Vec<u8>> {
        let mut len = [0u8; 4];
        s.read_exact(&mut len)
            .await
            .map_err(|e| transport(format!("adb closed the connection: {e}")))?;
        let n = std::str::from_utf8(&len)
            .ok()
            .and_then(|t| usize::from_str_radix(t, 16).ok())
            .ok_or_else(|| transport(format!("adb sent a bad length {len:?}")))?;
        let mut buf = vec![0u8; n];
        s.read_exact(&mut buf)
            .await
            .map_err(|e| transport(format!("adb closed the connection: {e}")))?;
        Ok(buf)
    }

    async fn host_query(&self, query: &str) -> Result<String> {
        self.server_answer(&quoted(query), async {
            let mut s = self.connect().await?;
            self.request(&mut s, query).await?;
            let body = self.read_hex_prefixed(&mut s).await?;
            Ok(String::from_utf8_lossy(&body).into_owned())
        })
        .await
    }

    pub async fn version(&self) -> Result<String> {
        self.host_query("host:version").await
    }

    pub async fn devices(&self) -> Result<Vec<AdbDevice>> {
        Ok(parse_devices(&self.host_query("host:devices-l").await?))
    }

    /// `mdns daemon version [...]` when the server resolves mDNS, an error when it does not.
    pub async fn mdns_check(&self) -> Result<String> {
        self.host_query("host:mdns:check").await
    }

    /// The server's mDNS listing, one `<instance>\t<service>\t<ip>:<port>` line per service.
    pub async fn mdns_services(&self) -> Result<String> {
        self.host_query("host:mdns:services").await
    }

    /// `adb pair`: the success line, or an error carrying the server's reason.
    pub async fn pair(&self, addr: &str, code: &str) -> Result<String> {
        let what = format!("pairing with {addr}");
        self.server_answer(&what, self.paired(addr, code)).await
    }

    async fn paired(&self, addr: &str, code: &str) -> Result<String> {
        let mut s = self.connect().await?;
        self.request(&mut s, &format!("host:pair:{code}:{addr}"))
            .await?;
        let mut status = [0u8; 4];
        s.read_exact(&mut status)
            .await
            .map_err(|e| transport(format!("adb closed the connection during pairing: {e}")))?;
        if &status == b"FAIL" {
            let message = self.read_hex_prefixed(&mut s).await?;
            return Err(transport(format!(
                "adb pair {addr} failed: {}",
                String::from_utf8_lossy(&message)
            )));
        }
        let mut rest =
            vec![
                0u8;
                usize::from_str_radix(std::str::from_utf8(&status).unwrap_or(""), 16)
                    .map_err(|_| transport(format!("adb answered pairing with {status:?}")))?
            ];
        s.read_exact(&mut rest)
            .await
            .map_err(|e| transport(format!("adb closed the connection during pairing: {e}")))?;
        Ok(String::from_utf8_lossy(&rest).into_owned())
    }

    /// `adb connect`: `connected to ...` or `already connected to ...`, or the reason it failed (as an `Ok` line, as adb reports it).
    pub async fn connect_device(&self, addr: &str) -> Result<String> {
        self.host_query(&format!("host:connect:{addr}")).await
    }

    /// `adb tcpip`: the device restarts adbd listening on `port`. The device's own answer is returned.
    pub async fn tcpip(&self, serial: &str, port: u16) -> Result<String> {
        let service = format!("tcpip:{port}");
        let mut s = self.transport_stream(serial, &service).await?;
        let mut answer = Vec::new();
        self.device_answer(serial, &quoted(&service), async {
            s.read_to_end(&mut answer)
                .await
                .map_err(|e| transport(format!("tcpip on {serial} failed: {e}")))
        })
        .await?;
        Ok(String::from_utf8_lossy(&answer).into_owned())
    }

    /// `Android 8.0 (API 26)`, from the device's build properties.
    pub async fn os_label(&self, serial: &str) -> Result<String> {
        let out = self
            .shell(
                serial,
                "getprop ro.build.version.release; getprop ro.build.version.sdk",
            )
            .await?;
        Ok(os_label(&String::from_utf8_lossy(&out.stdout)))
    }

    /// The phone's own serial number, the same over every connection to it. An empty answer or a failed `getprop` is
    /// an error: a device list must not read "no serial" as "not this phone".
    pub async fn hardware_serial(&self, serial: &str) -> Result<String> {
        let ask = || self.shell(serial, "getprop ro.serialno");
        let mut out = ask().await?;
        // A phone reached over the internet answered with nothing six times in 65 runs, and rightly when asked again.
        if out.exit_code == 0 && out.stdout.trim_ascii().is_empty() {
            out = ask().await?;
        }
        let read = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if out.exit_code != 0 || read.is_empty() {
            return Err(transport(format!(
                "{serial} did not report its serial number (`getprop ro.serialno` exited {} with {} characters)",
                out.exit_code,
                read.len()
            )));
        }
        Ok(read)
    }

    /// Stops the local server and starts it again as a child of this process, so it runs with this process's
    /// permissions. False for a server named by `ADB_SERVER_SOCKET`, which is not ours to restart.
    pub async fn restart_server(&self) -> Result<bool> {
        let Server::Local { program } = &self.server else {
            return Ok(false);
        };
        for arg in ["kill-server", "start-server"] {
            self.server_answer(&format!("`adb {arg}`"), async {
                tokio::process::Command::new(program)
                    .arg(arg)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .kill_on_drop(true)
                    .status()
                    .await
                    .map_err(|e| transport(not_run(program, arg, &e)))
            })
            .await?;
        }
        Ok(true)
    }

    pub async fn track_devices(&self) -> Result<DeviceTracker> {
        const TRACK: &str = "host:track-devices-l";
        self.server_answer(&quoted(TRACK), async {
            let mut s = self.connect().await?;
            self.request(&mut s, TRACK).await?;
            Ok(DeviceTracker { s })
        })
        .await
    }

    async fn transport_stream(&self, serial: &str, service: &str) -> Result<TcpStream> {
        self.opened(serial, service, &quoted(service)).await
    }

    async fn opened(&self, serial: &str, service: &str, what: &str) -> Result<TcpStream> {
        let attached = self.attached(serial, what).await?;
        self.served(serial, attached, service, what).await
    }

    /// The connection to `serial` attached, before the service it is for is asked for. It is the first of the two
    /// requests `opened` makes, and its time can be spent while the device answers something else; nothing reaches the
    /// device until `served`, which keeps the one limit the two requests share.
    pub(crate) async fn attached(&self, serial: &str, what: &str) -> Result<Attached> {
        if self
            .tethered
            .as_ref()
            .is_some_and(|(on, tether)| on == serial && tether.lost())
        {
            return Err(Error::DeviceGone {
                id: format!("android:{serial}"),
            });
        }
        let until = tokio::time::Instant::now() + self.quiet;
        let exchange = async {
            let mut s = self.connect().await?;
            self.request(&mut s, &format!("host:transport:{serial}"))
                .await?;
            Ok(s)
        };
        match tokio::time::timeout_at(until, exchange).await {
            Ok(Ok(s)) => Ok(Attached { s, until }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(self.quiet_spent(serial, what)),
        }
    }

    /// The service asked for on a connection `attached` made, and the stream it becomes.
    async fn served(
        &self,
        serial: &str,
        attached: Attached,
        service: &str,
        what: &str,
    ) -> Result<TcpStream> {
        let Attached { mut s, until } = attached;
        match tokio::time::timeout_at(until, self.request(&mut s, service)).await {
            Ok(Ok(())) => Ok(s),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(self.quiet_spent(serial, what)),
        }
    }

    /// Runs a command to completion with shell v2 framing. It fails once the command stays quiet past the limit.
    pub async fn shell(&self, serial: &str, cmd: &str) -> Result<ShellOutput> {
        let mut sh = self.shell_stream(serial, cmd).await?;
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        loop {
            match self.device_answer(serial, &quoted(cmd), sh.next()).await? {
                Some(ShellPacket::Stdout(d)) => stdout.extend(d),
                Some(ShellPacket::Stderr(d)) => stderr.extend(d),
                Some(ShellPacket::Exit(exit_code)) => {
                    return Ok(ShellOutput {
                        stdout,
                        stderr,
                        exit_code,
                    });
                }
                None => return Err(transport(format!("`{cmd}` ended without an exit code"))),
            }
        }
    }

    /// Starts a command whose input and output are the stream itself, unframed (`exec:`): for a command that is a
    /// connection, such as `nc`.
    pub async fn exec_stream(&self, serial: &str, cmd: &str) -> Result<TcpStream> {
        self.opened(serial, &format!("exec:{cmd}"), &quoted(cmd))
            .await
    }

    /// Starts a command and keeps the stream open. Closing the stream kills the command on the device.
    pub async fn shell_stream(&self, serial: &str, cmd: &str) -> Result<ShellStream> {
        let s = self
            .opened(serial, &format!("shell,v2,raw:{cmd}"), &quoted(cmd))
            .await?;
        Ok(ShellStream { s })
    }

    pub async fn push(&self, serial: &str, bytes: &[u8], path: &str, mode: u32) -> Result<()> {
        self.send(serial, bytes, path, mode, path).await
    }

    /// Writes `bytes` to `to` over the sync service; errors call the file `path`.
    async fn send(
        &self,
        serial: &str,
        bytes: &[u8],
        to: &str,
        mode: u32,
        path: &str,
    ) -> Result<()> {
        let what = format!("the push of {path}");
        let mut s = self.opened(serial, "sync:", &what).await?;
        let io = |e: std::io::Error| transport(format!("push to {path} failed: {e}"));
        let spec = format!("{to},{}", 0o100000 | mode);
        let mut head = b"SEND".to_vec();
        head.extend_from_slice(&(spec.len() as u32).to_le_bytes());
        head.extend_from_slice(spec.as_bytes());
        self.device_answer(serial, &what, async {
            s.write_all(&head).await.map_err(io)
        })
        .await?;
        for chunk in bytes.chunks(SYNC_CHUNK) {
            let mut m = b"DATA".to_vec();
            m.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
            m.extend_from_slice(chunk);
            self.device_answer(serial, &what, async { s.write_all(&m).await.map_err(io) })
                .await?;
        }
        let mtime = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as u32)
            .unwrap_or(0);
        let mut done = b"DONE".to_vec();
        done.extend_from_slice(&mtime.to_le_bytes());
        let mut reply = [0u8; 8];
        self.device_answer(serial, &what, async {
            s.write_all(&done).await.map_err(io)?;
            s.read_exact(&mut reply).await.map_err(io)
        })
        .await?;
        if &reply[..4] != b"OKAY" {
            let n = u32::from_le_bytes(reply[4..8].try_into().unwrap_or([0; 4])) as usize;
            let mut msg = vec![0u8; n.min(4096)];
            let _ = tokio::time::timeout(self.quiet, s.read_exact(&mut msg)).await;
            let said = String::from_utf8_lossy(&msg);
            if said.contains("No space left on device") {
                return Err(Error::Refused {
                    detail: format!(
                        "the device's storage is full, so {path} was not written ({said}): free some space on it and run the command again"
                    ),
                });
            }
            return Err(transport(format!(
                "push to {path} failed, so {path} was not written: {said}"
            )));
        }
        let _ = s.write_all(b"QUIT\0\0\0\0").await;
        Ok(())
    }

    /// `push` of a file that is not on the device yet. It is written beside `path` under a hidden name and moved there
    /// once whole, so a push that is cut leaves nothing at `path`; a file already there is not replaced.
    pub async fn push_new(&self, serial: &str, bytes: &[u8], path: &str, mode: u32) -> Result<()> {
        let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
        let part = format!("{dir}/.phonedriver-part-{}", crate::agent::random_hex(8)?);
        let moved = async {
            self.send(serial, bytes, &part, mode, path).await?;
            let command = format!("[ ! -e '{path}' ] && mv '{part}' '{path}'");
            self.shell(serial, &command).await
        }
        .await;
        if matches!(&moved, Ok(out) if out.exit_code == 0) {
            return Ok(());
        }
        let remove = format!("rm -f '{part}'");
        let _ = tokio::time::timeout(PART_REMOVAL, self.shell(serial, &remove)).await;
        let said = String::from_utf8_lossy(&moved?.stderr).into_owned();
        Err(Error::Refused {
            detail: match said.trim() {
                "" => format!("{path} is already on the device and was not replaced"),
                said => format!("{path} was not written: {said}"),
            },
        })
    }

    /// The bytes of the file at `path`, over the sync service. A file that turns out larger than `limit` is given
    /// up on as soon as it is.
    pub async fn pull(&self, serial: &str, path: &str, limit: u64) -> Result<Vec<u8>> {
        let what = format!("the pull of {path}");
        let mut s = self.opened(serial, "sync:", &what).await?;
        let io = |e: std::io::Error| transport(format!("pull of {path} failed: {e}"));
        let mut head = b"RECV".to_vec();
        head.extend_from_slice(&(path.len() as u32).to_le_bytes());
        head.extend_from_slice(path.as_bytes());
        self.device_answer(serial, &what, async {
            s.write_all(&head).await.map_err(io)
        })
        .await?;
        let mut bytes = Vec::new();
        loop {
            let mut packet = [0u8; 8];
            self.device_answer(serial, &what, async {
                s.read_exact(&mut packet).await.map_err(io)
            })
            .await?;
            let n = u32::from_le_bytes(packet[4..8].try_into().unwrap_or([0; 4])) as usize;
            match &packet[..4] {
                b"DATA" if n <= SYNC_CHUNK => {
                    if (bytes.len() + n) as u64 > limit {
                        return Err(Error::Refused {
                            detail: format!("{path} is over the limit of {limit} bytes"),
                        });
                    }
                    let at = bytes.len();
                    bytes.resize(at + n, 0);
                    self.device_answer(serial, &what, async {
                        s.read_exact(&mut bytes[at..]).await.map_err(io)
                    })
                    .await?;
                }
                b"DONE" => break,
                b"FAIL" => {
                    let mut msg = vec![0u8; n.min(4096)];
                    let _ = tokio::time::timeout(self.quiet, s.read_exact(&mut msg)).await;
                    return Err(Error::Refused {
                        detail: format!(
                            "{path} could not be read: {}",
                            String::from_utf8_lossy(&msg)
                        ),
                    });
                }
                other => {
                    return Err(transport(format!(
                        "pull of {path} failed: the device sent {:?}",
                        String::from_utf8_lossy(other)
                    )));
                }
            }
        }
        let _ = s.write_all(b"QUIT\0\0\0\0").await;
        Ok(bytes)
    }

    /// A duplex stream to TCP `port` on the device's own loopback, through the adb connection: no port is opened on
    /// this machine and no forward is left behind.
    pub async fn open_tcp(&self, serial: &str, port: u16) -> Result<TcpStream> {
        self.transport_stream(serial, &format!("tcp:{port}")).await
    }

    /// The ports on this machine that the device's `adb reverse` maps device ports to.
    pub async fn reverse_ports(&self, serial: &str) -> Result<Vec<u16>> {
        const LIST: &str = "reverse:list-forward";
        let mut s = self.transport_stream(serial, LIST).await?;
        let list = self
            .device_answer(serial, &quoted(LIST), self.read_hex_prefixed(&mut s))
            .await?;
        Ok(parse_reverse(&String::from_utf8_lossy(&list)))
    }

    /// A duplex stream to the abstract socket `name` on the device.
    pub async fn open_abstract(&self, serial: &str, name: &str) -> Result<TcpStream> {
        self.transport_stream(serial, &format!("localabstract:{name}"))
            .await
    }

    /// `open_abstract`'s first request: the device's connection attached, with the socket not asked for yet, so the
    /// agent is told nothing. The device costs nothing to hold, and `open_abstract_on` finishes the stream.
    pub(crate) async fn attach_abstract(&self, serial: &str, name: &str) -> Result<Attached> {
        let service = format!("localabstract:{name}");
        self.attached(serial, &quoted(&service)).await
    }

    /// `open_abstract` on a connection `attach_abstract` made, which shares `open_abstract`'s one limit.
    pub(crate) async fn open_abstract_on(
        &self,
        serial: &str,
        attached: Attached,
        name: &str,
    ) -> Result<TcpStream> {
        let service = format!("localabstract:{name}");
        self.served(serial, attached, &service, &quoted(&service))
            .await
    }
}

/// The connection to a device attached, waiting for the service it is for: `Adb::attached`, finished by `served`.
pub(crate) struct Attached {
    s: TcpStream,
    until: tokio::time::Instant,
}

/// A command as an error names it: quoted, and cut where a long one would bury the rest.
pub(crate) fn quoted(command: &str) -> String {
    match command.char_indices().nth(120) {
        Some((cut, _)) => format!("`{}…`", &command[..cut]),
        None => format!("`{command}`"),
    }
}

fn os_label(props: &str) -> String {
    let mut lines = props.lines().map(str::trim).filter(|l| !l.is_empty());
    match (lines.next(), lines.next()) {
        (Some(release), Some(api)) => format!("Android {release} (API {api})"),
        (Some(api), None) if api.chars().all(|c| c.is_ascii_digit()) => {
            format!("Android API {api}")
        }
        _ => "Android".to_string(),
    }
}

/// The host port of each `tcp:` mapping in `adb reverse --list`: `host-15 tcp:8081 tcp:8091` is 8091.
fn parse_reverse(text: &str) -> Vec<u16> {
    text.lines()
        .filter_map(|line| {
            let ports: Vec<&str> = line
                .split_whitespace()
                .filter_map(|t| t.strip_prefix("tcp:"))
                .collect();
            match ports[..] {
                [_, host] => host.parse().ok(),
                _ => None,
            }
        })
        .collect()
}

fn parse_devices(text: &str) -> Vec<AdbDevice> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let serial = parts.next()?.to_string();
            let state = match parts.next()? {
                "device" => DeviceState::Device,
                "offline" => DeviceState::Offline,
                "unauthorized" => DeviceState::Unauthorized,
                _ => DeviceState::Other,
            };
            let (mut model, mut transport_id) = (None, None);
            for part in parts {
                if let Some(m) = part.strip_prefix("model:") {
                    model = Some(m.to_string());
                } else if let Some(t) = part.strip_prefix("transport_id:") {
                    transport_id = t.parse().ok();
                }
            }
            Some(AdbDevice {
                serial,
                state,
                model,
                transport_id,
            })
        })
        .collect()
}

pub struct DeviceTracker {
    s: TcpStream,
}

impl DeviceTracker {
    /// The next full device list the server pushes; the first call returns the current list.
    pub async fn next(&mut self) -> Result<Vec<AdbDevice>> {
        let mut len = [0u8; 4];
        self.s
            .read_exact(&mut len)
            .await
            .map_err(|e| transport(format!("adb closed the device list stream: {e}")))?;
        let n = std::str::from_utf8(&len)
            .ok()
            .and_then(|t| usize::from_str_radix(t, 16).ok())
            .ok_or_else(|| transport(format!("adb sent a bad length {len:?}")))?;
        let mut buf = vec![0u8; n];
        self.s
            .read_exact(&mut buf)
            .await
            .map_err(|e| transport(format!("adb closed the device list stream: {e}")))?;
        Ok(parse_devices(&String::from_utf8_lossy(&buf)))
    }
}

pub struct ShellStream {
    s: TcpStream,
}

/// A second handle on a shell stream, which writes to the command's input while its output is read.
pub(crate) struct ShellInput(std::net::TcpStream);

impl ShellInput {
    /// Writes without waiting: a stream that takes nothing is an error.
    pub(crate) fn write(&mut self, data: &[u8]) -> std::io::Result<()> {
        std::io::Write::write_all(&mut self.0, &stdin_packet(0, data))
    }
}

fn stdin_packet(id: u8, data: &[u8]) -> Vec<u8> {
    let mut m = vec![id];
    m.extend_from_slice(&(data.len() as u32).to_le_bytes());
    m.extend_from_slice(data);
    m
}

impl ShellStream {
    pub(crate) fn with_input(self) -> Result<(ShellStream, ShellInput)> {
        let broke = |e: std::io::Error| transport(format!("shell stream: {e}"));
        let s = self.s.into_std().map_err(broke)?;
        let input = s.try_clone().map_err(broke)?;
        let s = TcpStream::from_std(s).map_err(broke)?;
        Ok((ShellStream { s }, ShellInput(input)))
    }

    async fn send(&mut self, id: u8, data: &[u8]) -> Result<()> {
        self.s
            .write_all(&stdin_packet(id, data))
            .await
            .map_err(|e| transport(format!("shell stream write failed: {e}")))
    }

    pub async fn write_stdin(&mut self, data: &[u8]) -> Result<()> {
        self.send(0, data).await
    }

    pub async fn close_stdin(&mut self) -> Result<()> {
        self.send(4, &[]).await
    }

    /// The next packet, or `None` once the device closed the stream.
    pub async fn next(&mut self) -> Result<Option<ShellPacket>> {
        let mut head = [0u8; 5];
        match self.s.read_exact(&mut head).await {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(e) => return Err(transport(format!("shell stream read failed: {e}"))),
        }
        let n = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
        if n > MAX_SHELL_PACKET {
            return Err(transport(format!(
                "the adb server sent a shell packet of {n} bytes; adb sends at most {MAX_SHELL_PACKET}"
            )));
        }
        let mut body = vec![0u8; n];
        self.s
            .read_exact(&mut body)
            .await
            .map_err(|e| transport(format!("shell stream read failed: {e}")))?;
        Ok(Some(match head[0] {
            1 => ShellPacket::Stdout(body),
            2 => ShellPacket::Stderr(body),
            3 => ShellPacket::Exit(body.first().copied().unwrap_or(0) as i32),
            other => return Err(transport(format!("unknown shell packet id {other}"))),
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn a_streams_two_requests_share_one_limit_rather_than_one_each() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut len = [0u8; 4];
            s.read_exact(&mut len).await.unwrap();
            let mut body =
                vec![0u8; usize::from_str_radix(std::str::from_utf8(&len).unwrap(), 16).unwrap()];
            s.read_exact(&mut body).await.unwrap();
            assert_eq!(
                String::from_utf8(body).unwrap(),
                "host:transport:emulator-5554"
            );
            tokio::time::sleep(Duration::from_millis(150)).await;
            s.write_all(b"OKAY").await.unwrap();
            let mut asked = [0u8; 64];
            while let Ok(n) = s.read(&mut asked).await {
                if n == 0 {
                    break;
                }
            }
        });
        let adb = super::Adb::with_addr(&addr).answering_within(Duration::from_millis(200));
        let began = Instant::now();
        let e = adb
            .open_abstract("emulator-5554", "lane")
            .await
            .unwrap_err();
        let took = began.elapsed();
        assert!(
            took < Duration::from_millis(300),
            "the attach spent 150 ms of the 200 ms limit, so the socket's own request has the 50 ms that is left and not a limit of its own: {took:?}"
        );
        assert!(
            e.to_string()
                .contains("gave `localabstract:lane` no answer in 0.2 s"),
            "{e}"
        );
    }

    #[tokio::test]
    async fn a_shell_packet_that_claims_gigabytes_is_an_error_not_an_allocation() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            let (mut s, _) = listener.accept().await.unwrap();
            s.write_all(&[1, 0xff, 0xff, 0xff, 0xff]).await.unwrap();
            let _ = s.write_all(&[0u8; 16]).await;
        });
        let mut sh = super::ShellStream {
            s: tokio::net::TcpStream::connect(addr).await.unwrap(),
        };
        let e = sh.next().await.unwrap_err();
        assert!(format!("{e:?}").contains("packet"), "{e:?}");
    }
}
