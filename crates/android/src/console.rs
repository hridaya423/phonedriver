//! The console of an Android emulator: the control port it opens on the machine that runs it (5554 for
//! `emulator-5554`). It is how a test touches the emulated fingerprint sensor (decision D63). The console asks for
//! the token the emulator wrote to `.emulator_console_auth_token` in the home folder of whoever started it.
//!
//! The port listens on that machine's loopback only. From another machine it is reached from inside the emulator,
//! where the host's loopback is `10.0.2.2`.

use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

const ANSWER_WAIT: Duration = Duration::from_secs(3);
/// How long the finger stays on the sensor. The emulator reports a touch when the finger comes down.
const TOUCH: Duration = Duration::from_millis(200);

/// The console port of an emulator's serial, such as 5554 for `emulator-5554`.
pub fn port(serial: &str) -> Option<u16> {
    serial.strip_prefix("emulator-")?.parse().ok()
}

/// The console's token, from `.emulator_console_auth_token` in the home folder of whoever started the emulator.
pub fn token() -> Option<String> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    std::fs::read_to_string(std::path::Path::new(&home).join(".emulator_console_auth_token")).ok()
}

/// Stops the emulator behind `console` with `kill`. The emulator answers `OK: killing emulator, bye bye` and closes
/// the connection without the `OK` line other commands end with; a console that closes before `kill` was sent, while
/// it greets or checks the token, has stopped nothing.
pub async fn kill_on(
    console: impl AsyncRead + AsyncWrite + Unpin,
    token: Option<&str>,
) -> Result<(), String> {
    run_on(console, token, &[KILL], Duration::ZERO, ANSWER_WAIT)
        .await
        .map(drop)
}

const KILL: &str = "kill";

/// Opens the console at `addr` on this machine.
pub async fn connect(addr: &str) -> Result<TcpStream, String> {
    tokio::time::timeout(ANSWER_WAIT, TcpStream::connect(addr))
        .await
        .map_err(|_| format!("the emulator console at {addr} did not answer"))?
        .map_err(|e| format!("cannot reach the emulator console at {addr}: {e}"))
}

/// Touches the emulator's fingerprint sensor with finger `finger` and lifts it again. `token` is the content of
/// the token file, used only when the console asks for it.
pub async fn touch_sensor(addr: &str, token: Option<&str>, finger: u32) -> Result<(), String> {
    touch_sensor_on(connect(addr).await?, token, finger).await
}

/// `touch_sensor` over a connection to the console that is already open, such as one made from inside the
/// emulator when the console's machine is not this one.
pub async fn touch_sensor_on(
    console: impl AsyncRead + AsyncWrite + Unpin,
    token: Option<&str>,
    finger: u32,
) -> Result<(), String> {
    run_on(
        console,
        token,
        &[&format!("finger touch {finger}"), "finger remove"],
        TOUCH,
        ANSWER_WAIT,
    )
    .await
    .map(drop)
}

/// The console commands an agent's `shell` may send, and for some the subcommands. The rest include commands that act
/// on the computer that runs the emulator: `screenrecord` and `network capture` write files there, `redir` opens its
/// ports, `kill` and `avd snapshot` end or change the emulator (decision D108).
const OFFERED: &[(&str, &[&str])] = &[
    ("geo", &[]),
    ("sms", &[]),
    ("power", &[]),
    ("network", &["speed", "delay", "status"]),
    ("sensor", &[]),
    ("rotate", &[]),
    ("finger", &[]),
    ("avd", &["name", "status"]),
];

/// Whether `command` may go to the console from an agent's `shell` call: one line, and one of the offered commands
/// unless `any`, which is true when the daemon was started with `PHONEDRIVER_HOST_SHELL=1`. The error never quotes
/// the command, which may be a secret.
pub fn check(command: &str, any: bool) -> Result<(), String> {
    one_line(command)?;
    if any {
        return Ok(());
    }
    let mut words = command.split_whitespace();
    let first = words.next().unwrap_or_default();
    let second = words.next().unwrap_or_default();
    let offered = OFFERED
        .iter()
        .any(|(name, subs)| *name == first && (subs.is_empty() || subs.contains(&second)));
    if offered {
        return Ok(());
    }
    let list: Vec<String> = OFFERED
        .iter()
        .map(|(name, subs)| match subs {
            [] => name.to_string(),
            _ => format!("{name} {}", subs.join("|")),
        })
        .collect();
    Err(format!(
        "this console command is not offered: some act on the computer that runs the emulator (`screenrecord` and `network capture` write files there, `redir` opens its ports, `kill` and `avd snapshot` end or change the emulator). Offered: {}. To send any console command, stop the daemon (`phonedriver daemon stop`) and start it with PHONEDRIVER_HOST_SHELL=1",
        list.join(", ")
    ))
}

/// The console reads a command up to the end of its line, so a line break in one would send a second command.
fn one_line(command: &str) -> Result<(), String> {
    if command.chars().any(char::is_control) {
        return Err(
            "a console command is one line: it cannot hold a line break or another control character".into(),
        );
    }
    Ok(())
}

/// The emulator answers `avd snapshot save` and `load` when it is done: 2.8 s and 3.9 s on an API 31 image with a
/// 323 MB snapshot, past `ANSWER_WAIT`.
const SNAPSHOT_WAIT: Duration = Duration::from_secs(120);

/// A name the emulator keeps a snapshot under: what `checkpoint` builds, never text from an agent.
fn snapshot_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() <= 80
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if ok {
        Ok(())
    } else {
        Err(format!("{name:?} is not a snapshot name"))
    }
}

/// `avd snapshot <verb> [name]` with `verb` one of `save`, `load`, `delete` and `list`. These are the console
/// commands `check` refuses an agent's `shell` (decision D108); `checkpoint` and `rewind` send them (decision D161).
pub async fn snapshot_on(
    console: impl AsyncRead + AsyncWrite + Unpin,
    token: Option<&str>,
    verb: &str,
    name: Option<&str>,
) -> Result<String, String> {
    if !matches!(verb, "save" | "load" | "delete" | "list") {
        return Err(format!("avd snapshot {verb} is not offered"));
    }
    let command = match name {
        Some(name) => {
            snapshot_name(name)?;
            format!("avd snapshot {verb} {name}")
        }
        None => format!("avd snapshot {verb}"),
    };
    run_on(console, token, &[&command], Duration::ZERO, SNAPSHOT_WAIT).await
}

/// The size `avd snapshot list` shows for the snapshot `name` (`323M`), in bytes.
pub fn snapshot_size(list: &str, name: &str) -> Option<u64> {
    let line = list
        .lines()
        .find(|l| l.split_whitespace().nth(1) == Some(name))?;
    let size = line.split_whitespace().nth(2)?;
    let (digits, unit) = size.split_at(size.len().checked_sub(1)?);
    let n: f64 = digits.parse().ok()?;
    let scale = match unit {
        "K" => 1024.0,
        "M" => 1024.0 * 1024.0,
        "G" => 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((n * scale) as u64)
}

/// Sends one console command, such as `geo fix -122.41 37.77`, and returns what the console said to it.
pub async fn command_on(
    console: impl AsyncRead + AsyncWrite + Unpin,
    token: Option<&str>,
    command: &str,
) -> Result<String, String> {
    one_line(command)?;
    run_on(console, token, &[command], Duration::ZERO, ANSWER_WAIT).await
}

/// Authenticates when the console asks, then sends `commands` in order with `pause` between them, and returns
/// what the console said to the last one.
async fn run_on(
    console: impl AsyncRead + AsyncWrite + Unpin,
    token: Option<&str>,
    commands: &[&str],
    pause: Duration,
    wait: Duration,
) -> Result<String, String> {
    let (read, mut write) = tokio::io::split(console);
    let mut lines = BufReader::new(read).lines();
    let mut answer = async |sent: Option<&str>| -> Result<String, String> {
        if let Some(line) = sent {
            write
                .write_all(format!("{line}\r\n").as_bytes())
                .await
                .map_err(|e| format!("the emulator console closed: {e}"))?;
        }
        let killing = sent == Some(KILL);
        let mut said = String::new();
        loop {
            let line = tokio::time::timeout(wait, lines.next_line())
                .await
                .map_err(|_| "the emulator console stopped answering".to_string())?
                .map_err(|e| format!("the emulator console closed: {e}"));
            let line = match line {
                Ok(Some(line)) => line,
                Ok(None) | Err(_) if killing => return Ok(said),
                Ok(None) => return Err("the emulator console closed".into()),
                Err(e) => return Err(e),
            };
            if line == "OK" || (killing && line.starts_with("OK: killing")) {
                return Ok(said);
            }
            if let Some(why) = line.strip_prefix("KO:") {
                return Err(format!("the emulator console refused: {}", why.trim()));
            }
            said.push_str(&line);
            said.push('\n');
        }
    };
    let banner = answer(None).await?;
    if banner.contains("Authentication required") {
        let token = token
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| format!("{NEEDS_TOKEN}: `.emulator_console_auth_token`, from the home folder of whoever started the emulator, has to be in the home folder here"))?;
        answer(Some(&format!("auth {token}"))).await?;
    }
    let mut said = String::new();
    for (i, command) in commands.iter().enumerate() {
        if i > 0 {
            tokio::time::sleep(pause).await;
        }
        said = answer(Some(command)).await?;
    }
    Ok(said)
}

/// How the refusal for a console that asks for a token starts.
pub const NEEDS_TOKEN: &str = "the emulator console asks for a token";

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    use super::*;

    /// A console that greets with `banner`, answers each line it is sent with the next of `answers`, and returns
    /// the lines it was sent.
    async fn console(
        banner: &'static str,
        answers: &'static [&'static str],
    ) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let served = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            write.write_all(banner.as_bytes()).await.unwrap();
            let mut lines = BufReader::new(read).lines();
            let mut got = Vec::new();
            for answer in answers {
                let Ok(Some(line)) = lines.next_line().await else {
                    break;
                };
                got.push(line);
                write.write_all(answer.as_bytes()).await.unwrap();
            }
            got
        });
        (addr, served)
    }

    const ASKS: &str = "Android Console: Authentication required\r\nAndroid Console: type 'auth <auth_token>' to authenticate\r\nAndroid Console: you can find your <auth_token> in \r\n'/Users/me/.emulator_console_auth_token'\r\nOK\r\n";

    #[tokio::test]
    async fn an_embedded_line_break_is_refused_and_nothing_reaches_the_console() {
        for command in [
            "screenrecord start /tmp/p/.env\r\nkill",
            "geo fix 1 2\nkill",
            "geo fix 1 2\rkill",
            "avd name\u{0}",
        ] {
            let (addr, served) = console(ASKS, &["OK\r\n", "OK\r\n", "OK\r\n"]).await;
            let stream = TcpStream::connect(&addr).await.unwrap();
            let e = command_on(stream, Some("s3cr3t"), command)
                .await
                .unwrap_err();
            assert!(e.contains("one line"), "{command:?}: {e}");
            assert!(served.await.unwrap().is_empty(), "{command:?}");
        }
    }

    const HOST_EFFECTS: &[&str] = &[
        "screenrecord start /Users/me/project/.env",
        "screenrecord screenshot /Users/me",
        "screenrecord stop",
        "network capture start /tmp/x.pcap",
        "redir add tcp:5000:6000",
        "kill",
        "avd snapshot save x",
        "avd snapshot load x",
        "avd snapshot delete x",
        "avd stop",
        "avd path",
        "GEO fix 1 2",
        "help",
        "",
    ];

    #[test]
    fn console_commands_that_act_on_the_computer_are_refused_and_the_offer_is_named() {
        for command in HOST_EFFECTS {
            let e = check(command, false).unwrap_err();
            assert!(
                e.contains("geo, sms, power, network speed|delay|status, sensor, rotate, finger, avd name|status"),
                "{command}: {e}"
            );
            assert!(e.contains("PHONEDRIVER_HOST_SHELL=1"), "{command}: {e}");
            assert!(!e.contains("/Users/me"), "{command}: {e}");
        }
    }
}
