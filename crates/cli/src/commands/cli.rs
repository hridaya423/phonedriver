use super::*;

pub(super) fn usage() -> String {
    use clap::CommandFactory;
    let verbs: Vec<String> = Cli::command()
        .get_subcommands()
        .filter(|c| !c.is_hide_set())
        .map(|c| format!("  {}", c.get_name()))
        .collect();
    format!(
        "usage: phonedriver <command>\n\nrun `phonedriver --help` for the options and exit codes\n\ncommands:\n{}",
        verbs.join("\n")
    )
}

pub(super) const AFTER_HELP: &str = "Examples:
  phonedriver devices
  phonedriver snapshot
  phonedriver tap \"Dark theme\"
  phonedriver scroll down --until \"About\"

Exit codes:
  0  done
  1  the command failed (the message says why)
  2  the command line is wrong
  3  a person must act on the device (unlock, trust, allow, or resume an agent they stopped); the message says what
  4  no device matches, or it was disconnected
  5  the action spends money or cannot be undone and the human has not approved it; ask them, then add --autonomous
  6  an `assert` failed: the screen is not as the run expects

When something goes wrong, see Debugging in docs/reference.md (https://github.com/hridaya423/phonedriver/blob/main/docs/reference.md#debugging): traces, daemon.log and the runner log.
Settings by environment variable are in its Environment variables table (PHONEDRIVER_HOME, PHONEDRIVER_TEAM, ...).";

/// How the refusal of a replay on another build ends.
pub(crate) const ANOTHER_BUILD: &str = "its screens may differ";

pub(super) const SET_VALUES: &str = "Values:
  on, off            a switch or a checkbox
  50% or 50          a slider: that far along its track, or that number
  2026-12-18, 19:45  a date or a time picker (24-hour)
  anything else      the text to type into a field, or the option to choose from a dropdown
  A radio button or a tab takes `on`.

Example:
  phonedriver set \"Name=Ada Lovelace\" \"Dark theme=on\" \"Volume=50%\" \"Plan=Pro\"";

#[derive(Parser)]
#[command(
    name = "phonedriver",
    version,
    disable_help_subcommand = true,
    after_help = AFTER_HELP,
    next_help_heading = "Global options"
)]
pub struct Cli {
    /// The device to use: an id from `phonedriver devices` such as `android:emulator-5554` or `sim:<udid>`, or just the part after the colon; a booted Simulator's name works too. With one device connected it is the default.
    #[arg(long, global = true, env = "PHONEDRIVER_DEVICE")]
    pub(super) device: Option<String>,
    /// A name for this agent's refs, diff baselines and device lease. Give each agent that shares a daemon its own.
    #[arg(
        long,
        global = true,
        env = "PHONEDRIVER_SESSION",
        default_value = "default"
    )]
    pub(super) session: String,
    /// Print the daemon's result as JSON.
    #[arg(long, global = true)]
    pub(super) json: bool,
    /// Do not wait for the screen to settle after the action.
    #[arg(long, global = true)]
    pub(super) no_settle: bool,
    /// How long to wait, in milliseconds: for the screen to settle after an action, or for what `wait` waits for (default 5000).
    #[arg(long, global = true)]
    pub(super) timeout: Option<u64>,
    /// How long to wait for an action's first visible change, in milliseconds (default 500).
    #[arg(long, global = true)]
    pub(super) expect_change: Option<u64>,
    /// A standing order for this command, repeatable: `dismiss:"No thanks"` taps the control with exactly that label when it interrupts (a dialog, a sheet, a system alert, the first screen of a launch); `alerts:allow`, `alerts:deny` or `alerts:stop` says what to do with a permission alert; `net` names every request the page made. Each is named in the reply. `phonedriver expect` keeps orders for the session.
    #[arg(long, global = true, action = clap::ArgAction::Append, value_name = "ORDER")]
    pub(super) expect: Vec<String>,
    /// Name every request the page made during the action in the reply, the slowest first, not only the failed and
    /// the unfinished ones (`--expect net`; Chrome and debug web views on Android, and on the iOS Simulator an app started by `launch --net`).
    #[arg(long, global = true)]
    pub(super) net: bool,
    /// Use a device that another session holds the lease on.
    #[arg(long, global = true)]
    pub(super) share: bool,
    /// Which screen to work on (Android): `main`, the phone's own screen (default), or `hidden`, a second screen the person holding the phone cannot see (Android 13 and later).
    #[arg(
        long,
        global = true,
        env = "PHONEDRIVER_DISPLAY",
        value_parser = ["main", "hidden"],
        default_value = "main"
    )]
    pub(super) display: String,
    #[command(subcommand)]
    pub(super) command: Option<Verb>,
}

pub(super) const UNUSED_GLOBALS: &[(&str, &[&str])] = &[
    (
        "devices",
        &[
            "session",
            "no_settle",
            "timeout",
            "expect_change",
            "share",
            "display",
        ],
    ),
    ("snapshot", &["expect_change"]),
    ("wait", &["no_settle"]),
    ("check", &["no_settle", "timeout", "expect_change"]),
    ("assert", &["no_settle", "expect_change"]),
    ("screenshot", &["no_settle", "timeout", "expect_change"]),
    ("apps", &["no_settle", "timeout", "expect_change"]),
    ("find", &["no_settle", "timeout", "expect_change"]),
    ("where", &["no_settle", "timeout", "expect_change"]),
    ("clipboard", &["no_settle", "timeout", "expect_change"]),
    ("files", &["no_settle", "timeout", "expect_change"]),
    ("sensor", &["no_settle", "timeout", "expect_change"]),
    ("release", &["no_settle", "timeout", "expect_change"]),
    (
        "resume",
        &[
            "session",
            "no_settle",
            "timeout",
            "expect_change",
            "share",
            "display",
        ],
    ),
    ("daemon", ALL_GLOBALS),
    ("farm", ALL_GLOBALS),
    (
        "doctor",
        &[
            "session",
            "no_settle",
            "timeout",
            "expect_change",
            "share",
            "display",
        ],
    ),
    (
        "start",
        &[
            "json",
            "no_settle",
            "timeout",
            "expect_change",
            "share",
            "display",
        ],
    ),
    (
        "wifi",
        &[
            "session",
            "json",
            "no_settle",
            "timeout",
            "expect_change",
            "share",
            "display",
        ],
    ),
    (
        "mcp",
        &[
            "session",
            "json",
            "no_settle",
            "timeout",
            "expect_change",
            "share",
        ],
    ),
    ("skill", ALL_GLOBALS),
    ("version", ALL_GLOBALS),
    (
        "ios",
        &[
            "session",
            "json",
            "no_settle",
            "timeout",
            "expect_change",
            "share",
            "display",
        ],
    ),
];

/// The commands an action goes through: only they take `--expect`.
pub(super) const TAKES_EXPECT: &[&str] = &[
    "tap", "drag", "pinch", "launch", "open", "swipe", "scroll", "type", "clear", "press", "back",
    "home", "batch", "replay",
];

pub(super) const ALL_GLOBALS: &[&str] = &[
    "device",
    "session",
    "json",
    "no_settle",
    "timeout",
    "expect_change",
    "share",
    "display",
];

pub(super) fn ignored_here(id: &'static str) -> clap::Arg {
    let long: &'static str = match id {
        "no_settle" => "no-settle",
        "expect_change" => "expect-change",
        "expect" => "expect",
        "net" => "net",
        "device" => "device",
        "session" => "session",
        "json" => "json",
        "timeout" => "timeout",
        "display" => "display",
        _ => "share",
    };
    let arg = clap::Arg::new(id).long(long).hide(true);
    match id {
        "json" | "no_settle" | "share" | "net" => arg.action(clap::ArgAction::SetTrue),
        "display" => arg.num_args(1).value_parser(["main", "hidden"]),
        "expect" => arg.num_args(1).action(clap::ArgAction::Append),
        "timeout" | "expect_change" => arg.num_args(1).value_parser(clap::value_parser!(u64)),
        _ => arg.num_args(1),
    }
}

pub(super) fn without_globals(cmd: clap::Command, unused: &[&'static str]) -> clap::Command {
    let existing: Vec<String> = cmd
        .get_arguments()
        .map(|a| a.get_id().as_str().to_string())
        .collect();
    let added = unused
        .iter()
        .filter(|id| !existing.iter().any(|e| e == **id))
        .map(|id| ignored_here(id));
    cmd.args(added)
        .mut_subcommands(|sub| without_globals(sub, unused))
}

/// The command line, with each global option left out of the help of the commands that ignore it. A command that
/// declares an option of the same name keeps clap from handing it the global one.
pub fn command() -> clap::Command {
    let mut cmd = <Cli as clap::CommandFactory>::command();
    for (verb, unused) in UNUSED_GLOBALS {
        cmd = cmd.mut_subcommand(*verb, |s| without_globals(s, unused));
    }
    let names: Vec<String> = cmd
        .get_subcommands()
        .map(|s| s.get_name().to_string())
        .filter(|n| !TAKES_EXPECT.contains(&n.as_str()))
        .collect();
    for name in names {
        cmd = cmd.mut_subcommand(name, |s| {
            let own = s.get_arguments().any(|a| a.get_id() == "net");
            let s = s.arg(ignored_here("expect"));
            if own { s } else { s.arg(ignored_here("net")) }
        });
    }
    cmd = cmd.mut_subcommand("devices", |s| s.arg(clear_default_arg()));
    cmd.build();
    cmd.mut_subcommands(own_options_only)
}

/// The unused options that are refused when typed: each asks for something the command would not do. `--device` and
/// `--session` say where a call goes and a wrapper adds them to every call, and a command that touches no screen
/// ignores a standing order (decision D151).
pub(super) const REFUSED_WHEN_UNUSED: &[&str] = &[
    "json",
    "no_settle",
    "timeout",
    "expect_change",
    "share",
    "display",
];

pub(super) fn typed_on_tree(m: &clap::ArgMatches, id: &str) -> bool {
    if m.try_contains_id(id).is_ok()
        && m.value_source(id) == Some(clap::parser::ValueSource::CommandLine)
    {
        return true;
    }
    m.subcommand()
        .is_some_and(|(_, sub)| typed_on_tree(sub, id))
}

pub(super) fn refuse_unused(matches: &clap::ArgMatches) -> Result<(), clap::Error> {
    let Some((verb, _)) = matches.subcommand() else {
        return Ok(());
    };
    let typed = UNUSED_GLOBALS
        .iter()
        .filter(|(v, _)| *v == verb)
        .flat_map(|(_, unused)| unused.iter())
        .filter(|id| REFUSED_WHEN_UNUSED.contains(id))
        .find(|id| typed_on_tree(matches, id));
    let Some(id) = typed else {
        return Ok(());
    };
    let instead = match (verb, *id) {
        ("doctor", "display") => "set PHONEDRIVER_DISPLAY for it",
        _ => "leave it out",
    };
    Err(command().error(
        clap::error::ErrorKind::UnknownArgument,
        format!(
            "`{verb}` does nothing with `--{}`: {instead}",
            id.replace('_', "-")
        ),
    ))
}

/// Runs the command line `command()` parsed.
pub fn start(matches: clap::ArgMatches) -> ExitCode {
    if let Err(e) = refuse_unused(&matches) {
        e.exit();
    }
    if let Some(("devices", devices)) = matches.subcommand()
        && devices.get_flag(CLEAR_DEFAULT)
    {
        return clear_default(&socket::home(), matches.get_flag("json"));
    }
    run(<Cli as clap::FromArgMatches>::from_arg_matches(&matches).unwrap_or_else(|e| e.exit()))
}

pub(super) const CLEAR_DEFAULT: &str = "clear_default";

pub(super) fn clear_default_arg() -> clap::Arg {
    clap::Arg::new(CLEAR_DEFAULT)
        .long("clear-default")
        .action(clap::ArgAction::SetTrue)
        .help("Forget the device `start` saved as the default, marked `(default)` in the list")
}

pub(super) fn clear_default(home: &std::path::Path, json: bool) -> ExitCode {
    match crate::start::forget(home) {
        Ok(was) => {
            match was {
                _ if json => println!("{}", json!({"cleared": was})),
                Some(id) => println!("ok forgot the saved default device {id}"),
                None => println!("ok no default device was saved"),
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: cannot forget the saved default device: {e}");
            ExitCode::from(1)
        }
    }
}

pub(super) const GLOBALS_POINTER: &str =
    "Options that apply to every command (--device, --json, --timeout, ...): `phonedriver --help`.";

/// A command's help lists its own options. The copies of the global options clap puts on it are hidden: they
/// were 14 lines on every command.
pub(super) fn own_options_only(cmd: clap::Command) -> clap::Command {
    let after = match cmd.get_after_help() {
        Some(own) => format!("{own}\n\n{GLOBALS_POINTER}"),
        None => GLOBALS_POINTER.to_string(),
    };
    cmd.mut_args(|a| if a.is_global_set() { a.hide(true) } else { a })
        .mut_subcommands(own_options_only)
        .after_help(after)
}
