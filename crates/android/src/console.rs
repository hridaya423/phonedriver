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

    #[tokio::test]
    async fn kill_stops_the_emulator_and_its_goodbye_is_not_an_error() {
        let (addr, served) = console(
            "Android Console: type 'help' for a list of commands\r\nOK\r\n",
            &["OK: killing emulator, bye bye\r\n"],
        )
        .await;
        kill_on(connect(&addr).await.unwrap(), None).await.unwrap();
        assert_eq!(served.await.unwrap(), ["kill"]);
        let (addr, _) = console(
            "Android Console: type 'help' for a list of commands\r\nOK\r\n",
            &["KO: unknown command\r\n"],
        )
        .await;
        let e = kill_on(connect(&addr).await.unwrap(), None)
            .await
            .unwrap_err();
        assert!(e.contains("refused"), "{e}");
        let (addr, served) = console(
            "Android Console: type 'help' for a list of commands\r\nOK\r\n",
            &[""],
        )
        .await;
        kill_on(connect(&addr).await.unwrap(), None).await.unwrap();
        assert_eq!(
            served.await.unwrap(),
            ["kill"],
            "closing after kill is done"
        );
    }

    #[tokio::test]
    async fn a_console_that_closes_before_kill_was_sent_stopped_nothing() {
        let (addr, served) = console("Android Console: type 'help'\r\n", &[]).await;
        let e = kill_on(connect(&addr).await.unwrap(), None)
            .await
            .unwrap_err();
        assert!(e.contains("closed"), "{e}");
        assert!(served.await.unwrap().is_empty());
        let (addr, served) = console(ASKS, &[""]).await;
        let e = kill_on(connect(&addr).await.unwrap(), Some("t"))
            .await
            .unwrap_err();
        assert!(e.contains("closed"), "{e}");
        assert_eq!(served.await.unwrap(), ["auth t"]);
    }

    const ASKS: &str = "Android Console: Authentication required\r\nAndroid Console: type 'auth <auth_token>' to authenticate\r\nAndroid Console: you can find your <auth_token> in \r\n'/Users/me/.emulator_console_auth_token'\r\nOK\r\n";

    #[test]
    fn the_port_is_the_number_in_an_emulators_serial() {
        assert_eq!(port("emulator-5554"), Some(5554));
        assert_eq!(port("R5CT123"), None);
        assert_eq!(port("192.168.1.4:5555"), None);
    }

    #[tokio::test]
    async fn a_touch_authenticates_then_puts_the_finger_down_and_lifts_it() {
        let (addr, served) = console(ASKS, &["OK\r\n", "OK\r\n", "OK\r\n"]).await;
        touch_sensor(&addr, Some("s3cr3t\n"), 1).await.unwrap();
        assert_eq!(
            served.await.unwrap(),
            ["auth s3cr3t", "finger touch 1", "finger remove"]
        );
    }

    #[tokio::test]
    async fn a_touch_goes_over_a_connection_that_is_already_open() {
        let (ours, theirs) = tokio::io::duplex(1024);
        let served = tokio::spawn(async move {
            let (read, mut write) = tokio::io::split(theirs);
            write.write_all(ASKS.as_bytes()).await.unwrap();
            let mut lines = BufReader::new(read).lines();
            let mut got = Vec::new();
            for _ in 0..3 {
                got.push(lines.next_line().await.unwrap().unwrap());
                write.write_all(b"OK\r\n").await.unwrap();
            }
            got
        });
        touch_sensor_on(ours, Some("s3cr3t"), 2).await.unwrap();
        assert_eq!(
            served.await.unwrap(),
            ["auth s3cr3t", "finger touch 2", "finger remove"]
        );
    }

    #[tokio::test]
    async fn a_console_that_asks_for_nothing_is_not_sent_a_token() {
        let (addr, served) = console(
            "Android Console: type 'help'\r\nOK\r\n",
            &["OK\r\n", "OK\r\n"],
        )
        .await;
        touch_sensor(&addr, None, 2).await.unwrap();
        assert_eq!(served.await.unwrap(), ["finger touch 2", "finger remove"]);
    }

    #[tokio::test]
    async fn a_command_answers_with_what_the_console_said_or_why_it_refused() {
        let (addr, served) = console(ASKS, &["OK\r\n", "Pixel_API_37\r\nOK\r\n"]).await;
        let stream = TcpStream::connect(&addr).await.unwrap();
        let said = command_on(stream, Some("s3cr3t"), "avd name")
            .await
            .unwrap();
        assert_eq!(said, "Pixel_API_37\n");
        assert_eq!(served.await.unwrap(), ["auth s3cr3t", "avd name"]);

        let (addr, _served) = console(
            "Android Console: type 'help'\r\nOK\r\n",
            &["KO: unknown command, try 'help'\r\n"],
        )
        .await;
        let stream = TcpStream::connect(&addr).await.unwrap();
        let e = command_on(stream, None, "geo fixx 1 2").await.unwrap_err();
        assert_eq!(
            e,
            "the emulator console refused: unknown command, try 'help'"
        );
    }

    #[tokio::test]
    async fn a_refusal_and_a_missing_token_say_what_is_wrong() {
        let (addr, _served) = console(ASKS, &["KO: authentication token does not match\r\n"]).await;
        let e = touch_sensor(&addr, Some("wrong"), 1).await.unwrap_err();
        assert!(e.contains("authentication token does not match"), "{e}");
        let (addr, _served) = console(ASKS, &[]).await;
        let e = touch_sensor(&addr, None, 1).await.unwrap_err();
        assert!(e.contains(".emulator_console_auth_token"), "{e}");
    }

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

    const OFFERED: &[&str] = &[
        "geo fix -122.41 37.77",
        "geo nmea $GPGGA,001431.092,0118.2653,N,10351.1359,E,0,00,,-19.6,M,4.1,M,,0000*5B",
        "geo gnss 1 2",
        "sms send 5551234 hello there",
        "sms pdu 0001",
        "power capacity 15",
        "power ac off",
        "power status discharging",
        "network speed edge",
        "network delay gprs",
        "network status",
        "sensor set acceleration 0:9.8:0",
        "sensor status",
        "rotate",
        "finger touch 1",
        "finger remove",
        "avd name",
        "avd status",
    ];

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
    fn the_console_commands_a_test_needs_are_offered() {
        for command in OFFERED {
            assert_eq!(check(command, false), Ok(()), "{command}");
        }
    }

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

    #[test]
    fn with_host_commands_allowed_every_console_command_goes_but_still_as_one_line() {
        for command in HOST_EFFECTS.iter().filter(|c| !c.is_empty()) {
            assert_eq!(check(command, true), Ok(()), "{command}");
        }
        for command in ["geo fix 1 2\r\nkill", "kill\n", "avd name\t"] {
            for any in [false, true] {
                let e = check(command, any).unwrap_err();
                assert!(e.contains("one line"), "{command:?}: {e}");
            }
        }
    }

    #[tokio::test]
    async fn a_snapshot_command_is_sent_for_the_four_verbs_and_a_name_that_is_not_a_name_is_not() {
        let (addr, served) = console("OK\r\n", &["OK\r\n", "OK\r\n"]).await;
        let stream = connect(&addr).await.unwrap();
        snapshot_on(stream, None, "save", Some("pd-signed-in"))
            .await
            .unwrap();
        let stream = connect(&addr).await;
        drop(stream);
        assert_eq!(served.await.unwrap(), ["avd snapshot save pd-signed-in"]);
        for bad in ["a b", "a;b", "", "x\ny"] {
            let (addr, _served) = console("OK\r\n", &[]).await;
            let stream = connect(&addr).await.unwrap();
            let e = snapshot_on(stream, None, "save", Some(bad))
                .await
                .unwrap_err();
            assert!(e.contains("is not a snapshot name"), "{bad:?}: {e}");
        }
        let (addr, _served) = console("OK\r\n", &[]).await;
        let stream = connect(&addr).await.unwrap();
        let e = snapshot_on(stream, None, "restart", None)
            .await
            .unwrap_err();
        assert!(e.contains("is not offered"), "{e}");
    }

    #[tokio::test]
    async fn the_agents_shell_still_may_not_send_snapshot_commands() {
        assert!(check("avd snapshot save x", false).is_err());
        assert!(check("avd snapshot load x", false).is_err());
        assert!(check("avd name", false).is_ok());
    }

    #[test]
    fn the_size_of_a_snapshot_is_read_from_the_listing() {
        let list = "List of snapshots present on all disks:\nID        TAG                 VM SIZE                DATE       VM CLOCK\n--        pd-probe               323M 2026-11-28 23:40:33   00:04:49.314\n";
        assert_eq!(snapshot_size(list, "pd-probe"), Some(323 * 1024 * 1024));
        assert_eq!(snapshot_size(list, "other"), None);
    }
}
