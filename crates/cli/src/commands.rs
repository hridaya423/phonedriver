//! The CLI verbs: argument parsing, the request each one sends, and how the reply prints.

use std::io::{IsTerminal, Read};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use base64::Engine;
use clap::builder::BoolishValueParser;
use clap::{Parser, Subcommand};
use serde_json::{Value, json};

use crate::client::{Client, Failure};
#[cfg(feature = "android")]
use crate::daemon::android::AdbSource;
use crate::daemon::ios::{PhysicalSource, SimSource};
use crate::daemon::sources::Sources;
use crate::daemon::trace::TraceOptions;
use crate::daemon::{Config, Daemon, socket};
use phonedriver_core::device::DisplayMode;
use phonedriver_core::error::{Category, STOPPED_ANSWERING, span};
use phonedriver_core::render::{json_safe, plural};
use phonedriver_core::scope::AppScope;

use crate::paths;
use crate::variables;
use crate::wire::{
    ActionResult, Approval, BatchResult, Crashed, DeviceEntry, FieldResult, Kind, Observation,
    ScreenshotResult, ShellResult, Transient, VERSION,
};

fn usage() -> String {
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

const AFTER_HELP: &str = "Examples:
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

const SET_VALUES: &str = "Values:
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
    device: Option<String>,
    /// A name for this agent's refs, diff baselines and device lease. Give each agent that shares a daemon its own.
    #[arg(
        long,
        global = true,
        env = "PHONEDRIVER_SESSION",
        default_value = "default"
    )]
    session: String,
    /// Print the daemon's result as JSON.
    #[arg(long, global = true)]
    json: bool,
    /// Do not wait for the screen to settle after the action.
    #[arg(long, global = true)]
    no_settle: bool,
    /// How long to wait, in milliseconds: for the screen to settle after an action, or for what `wait` waits for (default 5000).
    #[arg(long, global = true)]
    timeout: Option<u64>,
    /// How long to wait for an action's first visible change, in milliseconds (default 500).
    #[arg(long, global = true)]
    expect_change: Option<u64>,
    /// A standing order for this command, repeatable: `dismiss:"No thanks"` taps the control with exactly that label when it interrupts (a dialog, a sheet, a system alert, the first screen of a launch); `alerts:allow`, `alerts:deny` or `alerts:stop` says what to do with a permission alert; `net` names every request the page made. Each is named in the reply. `phonedriver expect` keeps orders for the session.
    #[arg(long, global = true, action = clap::ArgAction::Append, value_name = "ORDER")]
    expect: Vec<String>,
    /// Name every request the page made during the action in the reply, the slowest first, not only the failed and
    /// the unfinished ones (`--expect net`; Chrome and debug web views on Android, and on the iOS Simulator an app started by `launch --net`).
    #[arg(long, global = true)]
    net: bool,
    /// Use a device that another session holds the lease on.
    #[arg(long, global = true)]
    share: bool,
    /// Which screen to work on (Android): `main`, the phone's own screen (default), or `hidden`, a second screen the person holding the phone cannot see (Android 13 and later).
    #[arg(
        long,
        global = true,
        env = "PHONEDRIVER_DISPLAY",
        value_parser = ["main", "hidden"],
        default_value = "main"
    )]
    display: String,
    #[command(subcommand)]
    command: Option<Verb>,
}

const UNUSED_GLOBALS: &[(&str, &[&str])] = &[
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
    ("camera", &["no_settle", "timeout", "expect_change"]),
    ("location", &["no_settle", "timeout", "expect_change"]),
    ("posture", &["no_settle", "timeout", "expect_change"]),
    ("listen", &["no_settle", "timeout", "expect_change"]),
    ("release", &["no_settle", "timeout", "expect_change"]),
    (
        "beam",
        &["device", "no_settle", "timeout", "expect_change", "display"],
    ),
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
    ("up", ALL_GLOBALS),
    ("down", ALL_GLOBALS),
    ("status", ALL_GLOBALS),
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
    ("pair", ALL_GLOBALS),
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
        "untether",
        &[
            "session",
            "json",
            "no_settle",
            "timeout",
            "expect_change",
            "share",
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
const TAKES_EXPECT: &[&str] = &[
    "tap", "gesture", "drag", "pinch", "launch", "open", "swipe", "scroll", "type", "clear",
    "press", "back", "home", "batch", "replay",
];

const ALL_GLOBALS: &[&str] = &[
    "device",
    "session",
    "json",
    "no_settle",
    "timeout",
    "expect_change",
    "share",
    "display",
];

fn ignored_here(id: &'static str) -> clap::Arg {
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

fn without_globals(cmd: clap::Command, unused: &[&'static str]) -> clap::Command {
    cmd.args(unused.iter().map(|id| ignored_here(id)))
}

/// The command line, with each global option left out of the help of the commands that ignore it. A command that
/// declares an option of the same name keeps clap from handing it the global one.
pub fn command() -> clap::Command {
    let mut cmd = <Cli as clap::CommandFactory>::command();
    for (verb, unused) in UNUSED_GLOBALS {
        // A build without the `android` feature has no `pair` or `untether`, and clap panics when
        // `mut_subcommand` names a command that does not exist.
        if cmd.find_subcommand(verb).is_some() {
            cmd = cmd.mut_subcommand(*verb, |s| without_globals(s, unused));
        }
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
const REFUSED_WHEN_UNUSED: &[&str] = &[
    "json",
    "no_settle",
    "timeout",
    "expect_change",
    "share",
    "display",
];

fn refuse_unused(matches: &clap::ArgMatches) -> Result<(), clap::Error> {
    let Some((verb, _)) = matches.subcommand() else {
        return Ok(());
    };
    let typed = UNUSED_GLOBALS
        .iter()
        .filter(|(v, _)| *v == verb)
        .flat_map(|(_, unused)| unused.iter())
        .filter(|id| REFUSED_WHEN_UNUSED.contains(id))
        .find(|id| matches.value_source(id) == Some(clap::parser::ValueSource::CommandLine));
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

const CLEAR_DEFAULT: &str = "clear_default";

fn clear_default_arg() -> clap::Arg {
    clap::Arg::new(CLEAR_DEFAULT)
        .long("clear-default")
        .action(clap::ArgAction::SetTrue)
        .help("Forget the device `start` saved as the default, marked `(default)` in the list")
}

fn clear_default(home: &std::path::Path, json: bool) -> ExitCode {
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

const GLOBALS_POINTER: &str =
    "Options that apply to every command (--device, --json, --timeout, ...): `phonedriver --help`.";

/// A command's help lists its own options. The copies of the global options clap puts on it are hidden: they
/// were 14 lines on every command.
fn own_options_only(cmd: clap::Command) -> clap::Command {
    let after = match cmd.get_after_help() {
        Some(own) => format!("{own}\n\n{GLOBALS_POINTER}"),
        None => GLOBALS_POINTER.to_string(),
    };
    cmd.mut_args(|a| if a.is_global_set() { a.hide(true) } else { a })
        .mut_subcommands(own_options_only)
        .after_help(after)
}

const DIRECTIONS: [&str; 4] = ["up", "down", "left", "right"];

#[derive(Subcommand, Clone)]
pub(crate) enum Verb {
    /// List devices, tier, capabilities and leases. `(default)` marks the one `start` saved, which a command that
    /// names no device takes when several are connected.
    Devices,
    /// Start an iOS simulator or an Android virtual device that is off, by name or id. Without a name, list the
    /// ones that can be started.
    Boot {
        /// The model (`"iPhone 17"`, `Pixel_9`; any case; the newest system when several have the name) or the id.
        name: Option<String>,
    },
    /// Copy an iOS Simulator into `-n` devices of their own, each booted with no window and holding the source's
    /// apps, data and sign-ins, so that many agents start from one state: `phonedriver fork "iPhone 17" -n 4`.
    /// A copy is only consistent from a Simulator that is shut down; `--stop` shuts a running one down for the copy and
    /// starts it again. `fork list` shows the forks and what each came from; `fork rm <id>...` or `fork rm --all`
    /// deletes forks, never any other device.
    Fork {
        /// The model or id of the device to copy (omit it when one device is on), or `list`, or `rm` and the ids.
        args: Vec<String>,
        /// How many copies to make, 1 to 16.
        #[arg(short = 'n', long, default_value_t = 1)]
        n: usize,
        /// Shut the source down for the copy and start it again.
        #[arg(long)]
        stop: bool,
        /// With `rm`: every fork.
        #[arg(long)]
        all: bool,
    },
    /// Save a moment under a name, or list (`checkpoint list`) or delete (`checkpoint rm <name>`) the saved ones.
    /// `phonedriver checkpoint signed-in --app Shop` saves that app's data: the app is stopped while its data is
    /// copied, then started again. Without `--app`, an Android emulator saves its whole state (disk, memory and
    /// running apps), and any other device the data of the app in front. `rewind <name>` puts it back.
    Checkpoint {
        /// A name for the checkpoint (letters, digits, `-`, `_`, `.`), or `list`, or `rm` and a name.
        args: Vec<String>,
        /// The app whose data is saved: its name or id.
        #[arg(long)]
        app: Option<String>,
    },
    /// Put a checkpoint back: `phonedriver rewind signed-in`. An app's data is replaced and the app starts on its
    /// first screen; an emulator's whole state is replaced, and the screen is the saved one. What is there now is
    /// gone. On a phone only an app phonedriver installed is touched.
    Rewind {
        /// The checkpoint's name, from `checkpoint list`.
        name: String,
    },
    /// Print what is on screen, or what changed since the last observation.
    Snapshot {
        /// Print only what changed since the last observation.
        #[arg(long)]
        diff: bool,
        /// Print only the elements that can be tapped, typed into or scrolled.
        #[arg(long)]
        interactive: bool,
        /// Print only this element's subtree, its own text uncut: `@ref`.
        #[arg(long, alias = "in")]
        within: Option<String>,
        /// Cut the output to this many lines.
        #[arg(long)]
        max_lines: Option<usize>,
        /// Read the screen's pixels with OCR and add the text the tree lacks. Done automatically when the tree is empty or a web view has no children.
        #[arg(long)]
        pixels: bool,
        /// Add the screen's accessibility problems: controls with no name a screen reader can say, and tap targets
        /// under 44x44pt on iOS or 48x48 on Android. With `--source`, a finding on an Android layout view gets the
        /// attribute change that ends it.
        #[arg(long)]
        audit: bool,
        /// Add what is drawn wrong: texts and controls that cover each other, text cut short or off the screen's side,
        /// text under WCAG AA's contrast (4.5:1, or 3:1 for large text), and a screen that did not redraw since this
        /// session's last `--layout`.
        #[arg(long)]
        layout: bool,
        /// With `--layout`: list the contrast findings on stock iOS buttons and bars, which are otherwise counted in
        /// one line.
        #[arg(long, requires = "layout")]
        all: bool,
        /// After each element, the file and line of the app's code that made it: a Flutter or React Native debug build, or an Android app's layout views. A Jetpack Compose app gets only its layout views that have an id: Compose lines are not in this release.
        #[arg(long)]
        source: bool,
        /// Save the device's own tree and a screenshot as a test fixture.
        #[arg(long, hide = true)]
        save_fixture: Option<String>,
        /// Where `--save-fixture` writes; the default is the core crate's fixture directory.
        #[arg(long, hide = true)]
        fixture_dir: Option<PathBuf>,
    },
    /// Save a screenshot at one pixel per point and print its path.
    Screenshot {
        /// Write the PNG to this file, as `-o` does.
        #[arg(conflicts_with = "output")]
        file: Option<PathBuf>,
        /// Write the PNG here, on this machine, instead of printing the path on the daemon's machine.
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Draw a box and the `@eN` ref on every element that can be tapped or typed into.
        #[arg(long)]
        marks: bool,
        /// Only this element (`@ref` or its text) with 8 points around it. The output says the screen point of the
        /// picture's top left: add it to a pixel of the picture to get the point to tap. With `--unlabeled`, only
        /// the unlabeled controls inside it.
        #[arg(long, value_name = "TARGET")]
        within: Option<String>,
        /// One small picture of just the controls the snapshot shows with no text, side by side, each with its ref
        /// beside it. With none on screen, no picture is taken.
        #[arg(long, conflicts_with = "marks")]
        unlabeled: bool,
        /// Only the parts of the screen with detail the snapshot has no text for (a map, a canvas, a chart), each
        /// cut out with the screen point of its top left. With none, no picture is taken.
        #[arg(long, conflicts_with_all = ["marks", "unlabeled", "within", "output", "file"])]
        unexplained: bool,
    },
    /// Tap `@ref`, `#id`, `x,y` in points, or the element with this text.
    Tap {
        /// `@ref` from a snapshot, `#id` (quoted in a shell: `'#share'`), `x,y` in points, or the text of the element.
        target: String,
        /// With a text target, only an element with this role (`button`, `cell`, `textbox`, ...).
        #[arg(long)]
        role: Option<String>,
        /// Tap this many times, 80 ms apart.
        #[arg(long)]
        count: Option<u32>,
        /// Hold the press for this many milliseconds.
        #[arg(long)]
        long: Option<u32>,
        /// The tap opens a date or time picker: set it to this date (`2026-12-18`) or time (`19:45`, 24-hour), read it back and confirm.
        #[arg(long)]
        select: Option<String>,
        /// Tap a button that spends money or cannot be undone without asking the human. Only when the user has granted full autonomy.
        #[arg(long)]
        autonomous: bool,
    },
    /// Play fingers with timed paths, in points: `{"fingers": [[{"x": 100, "y": 300, "t_ms": 0}, {"x": 50, "y": 300, "t_ms": 300}]]}`.
    Gesture {
        /// The fingers as JSON.
        spec: String,
        /// Run it even when it commits a payment or another held action, without asking the human. Only when the user has granted full autonomy.
        #[arg(long)]
        autonomous: bool,
    },
    /// Press at `from`, hold, drag to `to` and lift: reorder a list, move an item, drag a handle. Targets are `@ref`, `x,y` or text.
    Drag {
        /// Where the finger goes down.
        from: String,
        /// Where it lifts.
        to: String,
        /// Run it even when it commits a payment or another held action, without asking the human. Only when the user has granted full autonomy.
        #[arg(long)]
        autonomous: bool,
    },
    /// Two fingers: `out` spreads them to zoom in, `in` closes them to zoom out. At the screen's center, or at `--at`.
    Pinch {
        /// `out` zooms in, `in` zooms out.
        #[arg(value_parser = ["in", "out"])]
        direction: String,
        /// The center of the pinch: `@ref`, `x,y` or text. Default is the middle of the screen.
        #[arg(long)]
        at: Option<String>,
        /// How far apart the fingers end (out) or start (in), as a share of the screen's shorter side; default 0.5.
        #[arg(long)]
        distance: Option<f32>,
        /// Run it even when it commits a payment or another held action, without asking the human. Only when the user has granted full autonomy.
        #[arg(long)]
        autonomous: bool,
    },
    /// Open an app by name or package and show its first screen.
    Launch {
        /// The app's name, package or bundle id; `phonedriver apps` lists them.
        app: String,
        /// Grant these runtime permissions first, so their dialog never appears: `notifications`, `camera`,
        /// `location`, or a full name such as `android.permission.CAMERA` (Android); `photos`, `location` and the other
        /// `simctl privacy` services (Simulator). A physical device only takes this for apps phonedriver installed or listed in `PHONEDRIVER_APPS_UNDER_TEST`.
        #[arg(long, value_delimiter = ',')]
        grant: Vec<String>,
        /// Stop the app first, so it opens on its first screen instead of where it was left.
        #[arg(long)]
        restart: bool,
        /// Start the app's launcher shortcut of this name instead, as `launch` lists them under `jumps` (Android).
        #[arg(long, value_name = "NAME", conflicts_with = "path")]
        jump: Option<String>,
        /// Go down this saved path of the app (`paths/<app id>/<NAME>.steps`, which `launch` lists) and answer with
        /// the screen it arrives on.
        #[arg(long, value_name = "NAME")]
        path: Option<String>,
        /// A value for a blank of the path, as `replay --var`.
        #[arg(long = "var", value_name = "NAME=VALUE", value_parser = parse_var, requires = "path")]
        vars: Vec<(String, String)>,
        /// Start a debuggable Jetpack Compose app again with phonedriver's reader in it, so `snapshot --source` and
        /// `where` name each Compose element's file and line (Android 10 or later). Refused in 0.2.0: Compose source
        /// lines are not in this release.
        #[arg(long, conflicts_with_all = ["jump", "path"])]
        source: bool,
    },
    /// Open a web link or deep link in the app that handles it.
    Open {
        /// The link, such as `https://example.com` or `myapp://item/3`.
        url: String,
        /// Open it in this app (name or id) instead of the default handler.
        #[arg(long)]
        app: Option<String>,
    },
    /// List the apps that can be launched, or `install <path>`, `stop`, `clear` (data) or `uninstall` one by name or id,
    /// or `grant` or `revoke` its permissions: `phonedriver apps revoke Maps location`, or `notify` it: send it a push
    /// notification to test how it handles one (the iOS Simulator only):
    /// `phonedriver apps notify Mail '{"aps":{"alert":"Hi"}}'` or `--file payload.json`.
    /// On a physical device `clear`, `uninstall`, `grant` and `revoke` only touch apps phonedriver installed, and the
    /// packages in `PHONEDRIVER_APPS_UNDER_TEST` (a comma list the daemon reads when it starts).
    Apps {
        /// What to do to an app. Omit it to list apps.
        #[arg(value_parser = ["install", "stop", "clear", "uninstall", "grant", "revoke", "notify"])]
        action: Option<String>,
        /// The app file to install (on the daemon's machine), or the app to act on.
        target: Option<String>,
        /// For `grant` and `revoke`: `notifications`, `camera`, `location`, or a full name such as
        /// `android.permission.CAMERA` (Android); `photos`, `location` and the other `simctl privacy` services
        /// (Simulator). For `notify`: the push notification as one JSON argument, such as
        /// `'{"aps":{"alert":"Hi"}}'`.
        permissions: Vec<String>,
        /// For `notify`: read the push notification's JSON from this file instead.
        #[arg(long, value_name = "PATH")]
        file: Option<std::path::PathBuf>,
    },
    /// Drag from the middle of the screen, or of `--from`, the way a finger does.
    Swipe {
        /// Where the finger moves.
        #[arg(value_parser = DIRECTIONS)]
        direction: String,
        /// Start the drag at this element or point: `@ref`, `x,y` or text.
        #[arg(long)]
        from: Option<String>,
        /// Share of the screen to cross, 0 to 1; the default is 0.5.
        #[arg(long)]
        distance: Option<f32>,
        /// Drag quickly, which lets a list fling.
        #[arg(long)]
        fast: bool,
        /// Run it even when it commits a payment or another held action, without asking the human. Only when the user has granted full autonomy.
        #[arg(long)]
        autonomous: bool,
    },
    /// Scroll the content so more of it shows in `direction`, or until `--until` text shows.
    Scroll {
        /// Which way more content should show.
        #[arg(value_parser = DIRECTIONS)]
        direction: String,
        /// The element to scroll: `@ref` or text. The default is the largest scrollable one.
        #[arg(long, alias = "in")]
        within: Option<String>,
        /// Keep scrolling until this text (`A|B` for either) or `@ref` is on screen.
        #[arg(long)]
        until: Option<String>,
        /// Give up after this many scrolls (the default is 30).
        #[arg(long)]
        max: Option<u32>,
        /// Keep scrolling and print every row of the list, up to this many (100 when no number is given).
        #[arg(long, num_args = 0..=1, default_missing_value = "100", conflicts_with = "until")]
        collect: Option<u32>,
        /// Run it even when it commits a payment or another held action, without asking the human. Only when the user has granted full autonomy.
        #[arg(long)]
        autonomous: bool,
    },
    /// The file and line of the app's code that made an element: `phonedriver where @e12`. A Flutter or React Native
    /// debug build gives them, as does an Android app's layout view; others answer what is missing.
    Where {
        /// The element: `@ref`, `#id` or its text.
        target: String,
    },
    /// List the elements whose text contains this text, in any case.
    Find {
        /// The text to look for; `A|B` finds either.
        text: String,
        /// Only elements with this role, such as `button` or `cell`.
        #[arg(long)]
        role: Option<String>,
    },
    /// Type text into a field. With `--into` the text replaces what the field holds. Secrets come from stdin or PHONEDRIVER_SECRET, never from arguments.
    Type {
        /// The text. Leave it out with `--secret`.
        text: Option<String>,
        /// Tap this field first: `@ref`, `x,y` or the field's text.
        #[arg(long)]
        into: Option<String>,
        /// How to enter it: `paste` (fast), `set` (replace the field's value) or `keys` (one key at a time).
        #[arg(long, value_parser = ["paste", "set", "keys"])]
        mode: Option<String>,
        /// Press enter after the text.
        #[arg(long)]
        submit: bool,
        /// With `--into`, add to the field's text instead of replacing it.
        #[arg(long)]
        append: bool,
        /// Read the text from stdin or PHONEDRIVER_SECRET and keep it out of logs and traces.
        #[arg(long)]
        secret: bool,
        /// With `--submit`, send a form that spends money or cannot be undone without asking the human. Only when the user has granted full autonomy.
        #[arg(long)]
        autonomous: bool,
    },
    /// Put each field of a form in the state its value names, in order, and read each back. Stops at the first field
    /// that fails; the ones before it stay set. A field that already holds its value is not touched.
    #[command(after_help = SET_VALUES)]
    Set {
        /// One `field=value` each: the field is the text beside it or an `@ref`, and the first `=` splits.
        #[arg(required_unless_present = "secret")]
        fields: Vec<String>,
        /// A field whose value is read from stdin or PHONEDRIVER_SECRET, never from arguments; set last.
        #[arg(long, value_name = "FIELD")]
        secret: Option<String>,
        /// Run it even when it taps a payment or another held action, without asking the human. Only when the user has granted full autonomy.
        #[arg(long)]
        autonomous: bool,
    },
    /// Empty a text field: `@ref`, `x,y` or the field's text.
    Clear {
        /// `@ref`, `x,y` or the field's text.
        target: String,
        /// Run it even when it commits a payment or another held action, without asking the human. Only when the user has granted full autonomy.
        #[arg(long)]
        autonomous: bool,
    },
    /// Run a command in the device's shell (Android: the agent's shell, no `adb` spawn, or `emu <command>` for an
    /// emulator's console; Simulator: `simctl <subcommand> ...` with the device filled in, and programs only with
    /// PHONEDRIVER_HOST_SHELL=1). Prints the exit code, trimmed output, and what changed on
    /// screen. Secrets come from stdin or PHONEDRIVER_SECRET.
    Shell {
        /// The command, such as `cmd uimode night yes`. Leave it out with `--secret`.
        command: Option<String>,
        /// Keep only output lines containing one of these words, separated by `|`, ignoring case.
        #[arg(long)]
        grep: Option<String>,
        /// Keep this many lines of output (default 40, 0 keeps all).
        #[arg(long)]
        head: Option<usize>,
        /// Run a command that is refused on a physical device (wipes, `rm -r` of storage, removing apps phonedriver did not install).
        #[arg(long)]
        force: bool,
        /// Kill the command after this many seconds (default 30, at most 600).
        #[arg(long)]
        time_limit: Option<u64>,
        /// Read the command from stdin or PHONEDRIVER_SECRET and keep it out of logs and traces.
        #[arg(long)]
        secret: bool,
    },
    /// Save what this session has done so far as a steps file that `replay` runs again with no model. The
    /// session's list of steps starts again empty. Saved as `paths/<app id>/<name>.steps` the run is a path of that
    /// app: it ends by waiting for the screen it arrived on, `launch` names it, and a replay answers with the screen.
    Save {
        /// Where to write the steps, one JSON object a line.
        file: PathBuf,
        /// Save the steps of two or more devices as one scene, in the order they were done, each step naming who
        /// did it: `--as alice=emulator-5554 --as bob=emulator-5558`. Experimental.
        #[arg(long = "as", value_name = "NAME=DEVICE", value_parser = crate::scene::parse_person)]
        people: Vec<(String, String)>,
    },
    /// Run a steps file from `save`, in order, with no model. It stops at the first step that fails, or that
    /// changes nothing where it changed the screen when saved, prints the screen and says how to go on.
    Replay {
        /// The steps file.
        file: PathBuf,
        /// Start at this step (1 is the first), after doing the one before it yourself.
        #[arg(long, default_value_t = 1)]
        from: usize,
        /// Compare the screen after each step with the screenshot this folder keeps for it, and stop at the first
        /// whose text changed. A step with no screenshot there keeps its own. The status bar and a Simulator's home indicator are left out.
        #[arg(long, value_name = "DIR")]
        screens: Option<PathBuf>,
        /// A value for `{{name}}` in the file's text, such as `--var user=ada`; repeat it for more. `{{run}}` is a
        /// short id new in every replay. A variable is not a secret: a secret is read from the environment variable
        /// the file names (`PHONEDRIVER_SECRET_1`, ...).
        #[arg(long = "var", value_name = "NAME=VALUE", value_parser = parse_var)]
        vars: Vec<(String, String)>,
        /// Run on another build of an app than the one the file was saved on, which it otherwise refuses.
        #[arg(long)]
        any_build: bool,
        /// Stop after this step: an approval given for one step covers that step alone.
        #[arg(skip)]
        until: Option<usize>,
        /// Go on after a failed assertion and report every one that failed (the exit code is 6), where it stops at
        /// the first.
        #[arg(long)]
        keep_going: bool,
        /// When the control a step names is gone, find it by where it sat between its neighbours and say what was
        /// found; it refuses a control of another kind, one that spends or deletes, and a choice between two.
        #[arg(long)]
        heal: bool,
        /// With `--heal`: write the healed steps back to the file, once every step of the run has passed.
        #[arg(long, requires = "heal")]
        write: bool,
        /// The device of each person a scene's steps name, such as `--as alice=emulator-5554`; repeat it for each.
        /// Experimental.
        #[arg(long = "as", value_name = "NAME=DEVICE", value_parser = crate::scene::parse_person)]
        people: Vec<(String, String)>,
        /// Give a person of the scene an Android user of their own for this run, with these apps, on the lane `--as`
        /// gives them, such as `--profile bob=com.example.chat`. It is removed when the run ends. Experimental.
        #[arg(long = "profile", value_name = "NAME=PACKAGE[,PACKAGE]", value_parser = crate::profile::parse)]
        profiles: Vec<(String, Vec<String>)>,
        /// Pin the environment this file holds for the run (`phonedriver env`) instead of the `.env` file beside the
        /// steps, and put it back afterwards.
        #[arg(long, value_name = "FILE")]
        env: Option<PathBuf>,
        /// Leave the `.env` file beside the steps alone: run on the device as it is.
        #[arg(long)]
        no_env: bool,
        /// Shake the run on an Android emulator: between steps, a rotation, the app sent to the background and
        /// back, a low-memory signal, a notification, or three seconds without network, chosen by this seed
        /// (`--chaos 7`, or `--chaos 7:50` for an interruption in half of the gaps; 30 percent otherwise). The same
        /// seed shakes the same places. The reply names the interruptions and the step that broke. A step that
        /// spends money or deletes is never interrupted before it.
        #[arg(long, value_name = "SEED[:PERCENT]")]
        chaos: Option<String>,
        /// Run once for each test persona and say how each went (`edge-unicode,rtl-arabic`): a persona is a fixed
        /// set of values that fill the file's `{{name}}`, `{{first}}`, `{{last}}`, `{{email}}`, `{{phone}}`,
        /// `{{username}}`, `{{birthday}}`, `{{address}}`, `{{city}}`, `{{company}}` and `{{bio}}`. The personas are
        /// edge-unicode, rtl-arabic, long-names, leap-day and invalid-email. A `--var` beats a persona's value.
        #[arg(long, value_name = "PERSONA", value_delimiter = ',')]
        persona: Vec<String>,
    },
    /// Watch a built app and land back on the screen being worked on after each build: once the file stops
    /// changing, install it, start it, go down the saved path to that screen (`paths/<app id>/<NAME>.steps`, as
    /// `launch --path` takes it) and print what changed there since the last arrival. A crash on the way prints its
    /// first frame in the app's code; a step that finds nothing prints the screen it met. Stop it with Ctrl-C.
    Dev {
        /// The built app: an `.apk`, or an iOS Simulator `.app` folder.
        artifact: PathBuf,
        /// The saved path to the screen being worked on; `<app id>/<name>` when two apps have a path of that name.
        #[arg(long, value_name = "NAME")]
        path: String,
        /// Install, go down the path and print the difference once, then exit: 0 when the path arrived, 1 when not.
        #[arg(long)]
        once: bool,
        /// A value for a blank of the path, as `replay --var`.
        #[arg(long = "var", value_name = "NAME=VALUE", value_parser = parse_var)]
        vars: Vec<(String, String)>,
        /// The build command, after `--`: `dev app-debug.apk --path checkout -- ./gradlew assembleDebug`. With it,
        /// `dev` watches the files git lists in this folder and runs the command on each change; a build that
        /// fails prints its last lines and installs nothing.
        #[arg(last = true, value_name = "BUILD")]
        build: Vec<String>,
    },
    /// Watch a person do a flow on the phone once and save it as a steps file that `replay` runs with no model.
    /// Each touch prints as the step it became, named by what was under the finger; typed text becomes a blank with
    /// what was typed as its example, and a password a secret the replay reads from its environment. Enter here,
    /// `teach --stop` from another shell, or the live page's button ends it.
    Teach {
        /// The steps file: `internet` saves `internet.steps`; `paths/<app id>/<name>.steps` saves a path of that app.
        #[arg(required_unless_present = "stop")]
        file: Option<PathBuf>,
        /// Open this app on its first screen before watching, so the flow starts there and replays from anywhere.
        #[arg(long)]
        app: Option<String>,
        /// End the teaching on the device; the shell that began it saves the steps.
        #[arg(long, conflicts_with_all = ["file", "app"])]
        stop: bool,
    },
    /// Watch a person drive the phone, by hand or from the live page, and flag what fails without saying so: a
    /// request sent twice for one touch, a late-frame spike, a crash, a dead or rage tap, an error response the screen
    /// never showed. Sends nothing to the phone. Enter, Ctrl-C or `ghost --stop` ends it and writes the findings.
    Ghost {
        /// The findings file.
        #[arg(long, default_value = "ghost.md", value_name = "FILE")]
        out: PathBuf,
        /// Also save the person's touches as a steps file that `replay` runs.
        #[arg(long, value_name = "FILE")]
        steps: Option<PathBuf>,
        /// Open this app on its first screen before watching, so the saved steps replay from anywhere.
        #[arg(long)]
        app: Option<String>,
        /// End the watching on the device; the shell that began it writes the files.
        #[arg(long, conflicts_with_all = ["out", "steps", "app"])]
        stop: bool,
    },
    /// Record the screen to an MP4 file (Android and the iOS Simulator): `record start`, the actions to show, then `record stop`, which
    /// prints the file and, beside it, a `.steps.jsonl` file of the actions done meanwhile with their times.
    Record {
        /// What to do: `start` or `stop`.
        #[arg(value_parser = ["start", "stop"])]
        action: String,
        /// With `start`: write the video to this path on the daemon's machine instead of under its `tmp` folder.
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Experimental. Dress the status bar for a recording (Android and the iOS Simulator): `demo on` shows 9:41, a full
    /// battery and full signal, and no notification icons; `demo off` puts back each value it changed; `demo` alone
    /// says which it is.
    Demo {
        /// `on` or `off`; without it, say whether the status bar is dressed.
        #[arg(value_parser = ["on", "off"])]
        action: Option<String>,
    },
    /// Pin the environment a run depends on (Android emulators and the iOS Simulator): `env set locale=de-DE clock=24
    /// font=1.3 theme=dark demo=on`, and on Android `tz` and `animations` too, pins each and writes down what it was, `env restore` puts
    /// it all back, and `env` alone says what is pinned. `--from run.env` reads the pairs from a file and `--save
    /// run.env` writes them to one; `replay run.steps` pins the `run.env` beside the steps, and puts it back
    /// afterwards, also when the run fails or the daemon dies.
    Env {
        /// `set` or `restore`; without one, say what is pinned.
        #[arg(value_parser = ["set", "restore"])]
        action: Option<String>,
        /// With `set`: `key=value` pairs. The keys are locale, tz, clock, font, theme, animations and demo. `clock` is `12` or `24`, the hour format: it does not set or freeze the time.
        pairs: Vec<String>,
        /// With `set`: read the pairs from this file (pairs on the command line win).
        #[arg(long, value_name = "FILE")]
        from: Option<PathBuf>,
        /// With `set`: write the pairs to this file, for `replay` to pin beside the steps.
        #[arg(long, value_name = "FILE")]
        save: Option<PathBuf>,
    },
    /// Draw every tap of recorded runs on the screens they landed on, and mark the spots tapped to no effect:
    /// `phonedriver heatmap traces/01J.jsonl -o map.png`. It reads the daemon's traces (their folder, a file or an
    /// id; every trace when none is named). Start the daemon with `PHONEDRIVER_TRACE_SCREENS=1` to get the screens
    /// under the spots. A dead zone is a spot every tap of which changed nothing; a rage-tap is three or more such
    /// taps within two seconds.
    Heatmap {
        /// Trace files, folders of them, or trace ids.
        traces: Vec<PathBuf>,
        /// The picture to write.
        #[arg(short, long, value_name = "FILE", default_value = "heatmap.png")]
        out: PathBuf,
    },
    /// Saved runs for common system flows: `recipe list`, `recipe run android-settings-display`,
    /// `recipe pull <git address>`.
    Recipe {
        #[command(subcommand)]
        what: RecipeCommand,
    },
    /// Run a saved run under every combination of settings and say which runs failed and where:
    /// `phonedriver matrix checkout.steps --locale en-US,de-DE --theme light,dark --font 1,1.3`. Each run pins its
    /// values (`env`), replays, and puts them back, on one device after another, or on several at once with
    /// `--on a,b,c`. A failed run keeps a screenshot in the folder `--out` names (`matrix-<name>`). With `--text`
    /// the screen after each step is also checked for text cut short on screen and, across `--locale`s, for text
    /// that did not change with the language (the first locale is the one to compare with).
    Matrix {
        /// The steps file.
        file: PathBuf,
        /// Locales, such as `en-US,de-DE,ja-JP`.
        #[arg(long, value_delimiter = ',')]
        locale: Vec<String>,
        /// `light`, `dark` or both.
        #[arg(long, value_delimiter = ',')]
        theme: Vec<String>,
        /// Font scales, such as `1,1.3,2`.
        #[arg(long, value_delimiter = ',')]
        font: Vec<String>,
        /// Screen sizes as pixels and density, such as `default,720x1280@320`, on an Android emulator. `default` is
        /// the device's own size, which Android does not pin.
        #[arg(long, value_delimiter = ',')]
        size: Vec<String>,
        /// Time zones, such as `Europe/Berlin,Asia/Tokyo`.
        #[arg(long, value_delimiter = ',')]
        tz: Vec<String>,
        /// `12` and `24`.
        #[arg(long, value_delimiter = ',')]
        clock: Vec<String>,
        /// Devices to spread the runs over, at once; each device runs its share one after another.
        #[arg(long, value_delimiter = ',')]
        on: Vec<String>,
        /// Check each screen for cut text, and for text that stays the same across locales.
        #[arg(long)]
        text: bool,
        /// With `--text`: strings that are the same in every language on purpose.
        #[arg(long, value_delimiter = ',')]
        keep: Vec<String>,
        /// Check each screen for what is drawn wrong, as `snapshot --layout` does.
        #[arg(long)]
        layout: bool,
        /// With `--layout`: list the contrast findings on stock iOS buttons and bars too.
        #[arg(long, requires = "layout")]
        all: bool,
        /// Where failure screenshots go.
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// A value for `{{name}}` in the file's text, as in `replay`.
        #[arg(long = "var", value_name = "NAME=VALUE", value_parser = parse_var)]
        vars: Vec<(String, String)>,
    },
    /// Play one saved run on an old and a new build of its app, in turns on one Android emulator or iOS Simulator,
    /// and say what differs: `phonedriver diff-builds checkout.steps --old old.apk --new new.apk`. After each step it
    /// compares what the screen says, its pixels, the time the step took to settle and the audit's findings, and at
    /// the end the app's memory. The file starts with `launch <app> --restart`. The app is removed and installed
    /// before every run, with its data. Exits 0 when nothing differs and 1 when something does, and writes
    /// `report.html`, `report.json`, and `summary.md` with a `step-<n>.png` of both screens for a pull request.
    DiffBuilds {
        /// The steps file.
        file: PathBuf,
        /// The old build: an `.apk`, or a Simulator's `.app`.
        #[arg(long, value_name = "FILE")]
        old: PathBuf,
        /// The new build of the same app.
        #[arg(long, value_name = "FILE")]
        new: PathBuf,
        /// Runs of each build, in turns. What differs counts when it differs in every pair; times need 2.
        #[arg(long, default_value_t = 3, value_parser = clap::value_parser!(u32).range(1..=20))]
        runs: u32,
        /// Where the report goes (`diff-builds-<date>-<time>`).
        #[arg(short, long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// A value for `{{name}}` in the file's text, as in `replay`.
        #[arg(long = "var", value_name = "NAME=VALUE", value_parser = parse_var)]
        vars: Vec<(String, String)>,
    },
    /// `matrix` over locales with the text checks on: `phonedriver i18n checkout.steps --locales en-US,de-DE,ja-JP`
    /// replays the run in each language and reports text cut short and text left untranslated.
    I18n {
        /// The steps file.
        file: PathBuf,
        /// The locales; the first is the one the others are compared with.
        #[arg(long, value_delimiter = ',', required = true)]
        locales: Vec<String>,
        /// Devices to spread the runs over.
        #[arg(long, value_delimiter = ',')]
        on: Vec<String>,
        /// Strings that are the same in every language on purpose.
        #[arg(long, value_delimiter = ',')]
        keep: Vec<String>,
        /// Where screenshots go.
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// A value for `{{name}}` in the file's text.
        #[arg(long = "var", value_name = "NAME=VALUE", value_parser = parse_var)]
        vars: Vec<(String, String)>,
    },
    /// Take the pictures an app store asks for, at each moment a `shot` step of the saved run marks: `phonedriver
    /// store-shots checkout.steps --sizes android-phone,android-tablet-10 --locales en-US,de-DE`. Each size and
    /// language pins its environment (`env`: the size on an Android emulator, the language, and the status bar
    /// dressed as `demo on` does), replays, takes the pictures into `--out` (`store-shots-<name>/<size>/<locale>/<shot>.png`),
    /// checks each file's pixel size against the store's, and writes `manifest.json`. An iPhone or iPad is the size
    /// of its model: name that size with `--sizes`.
    StoreShots {
        /// The steps file.
        file: PathBuf,
        /// Store sizes: iphone-6.9, iphone-6.7, iphone-6.5, iphone-6.3, ipad-13, android-phone, android-tablet-7,
        /// android-tablet-10.
        #[arg(long, value_delimiter = ',')]
        sizes: Vec<String>,
        /// Locales, such as `en-US,de-DE`.
        #[arg(long, value_delimiter = ',')]
        locales: Vec<String>,
        /// Where the pictures and the manifest go.
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// A value for `{{name}}` in the file's text.
        #[arg(long = "var", value_name = "NAME=VALUE", value_parser = parse_var)]
        vars: Vec<(String, String)>,
    },
    /// Mark this moment of the session as a store screenshot: `phonedriver shot home` leaves a `shot "home"` step in
    /// the run that `save` writes. A plain `replay` passes it by; `store-shots` takes the picture there.
    Shot {
        /// A name for the picture: letters, digits, `-`, `_` and `.`.
        name: String,
    },
    /// Print the last log lines of the app in front, or of the named app, and its last crash (Android).
    Logs {
        /// The app's name or id; the default is the app in front.
        app: Option<String>,
        /// Keep only lines containing one of these words, separated by `|`, ignoring case.
        #[arg(long)]
        grep: Option<String>,
        /// Keep this many of the last lines (default 40, 0 keeps all).
        #[arg(long)]
        head: Option<usize>,
        /// Read this many seconds back (default 60).
        #[arg(long)]
        since: Option<u64>,
        /// List the web page's requests seen in this session, newest last, instead of log lines.
        #[arg(long)]
        net: bool,
        /// With `--net`, only the requests that failed.
        #[arg(long, requires = "net")]
        failed: bool,
        /// With `--net`, show paths even after a password or code field was on screen: what a person typed there may be
        /// in them, and it cannot be masked.
        #[arg(long, requires = "net")]
        paths: bool,
    },
    /// Put a picture in front of an Android emulator's camera (an emulator `phonedriver boot` started): `camera show
    /// qr:phonedriver://login/ab12` a QR code, `camera show shot.png` a PNG, `camera show --from <device>` what
    /// another device's screen shows now, and `camera clear` nothing. An app sees it the next time it opens the
    /// camera. A phone, the iOS Simulator and an iPhone have no camera phonedriver can feed.
    Camera {
        /// `show` or `clear`.
        #[arg(value_parser = ["show", "clear"])]
        action: String,
        /// For `show`: a PNG file, or `qr:` and the text to draw as a QR code.
        what: Option<String>,
        /// For `show`: use a screenshot of this device (an id or a name), not a file.
        #[arg(long)]
        from: Option<String>,
    },
    /// Put a device somewhere (an Android emulator or phone, an iOS Simulator): `location 37.7749,-122.4194`;
    /// `location walk route.gpx` or `location walk "37.77,-122.41;37.78,-122.40"` walks the places in order, a place
    /// each second, at `--speed` meters a second (default 5), and ends when the walk does; `location clear` lets the
    /// device find its own place again. An app sees it with the location permission the app already has. The
    /// device stays there until `clear`. An iPhone is not built.
    Location {
        /// `latitude,longitude`; `walk` and then a GPX file or places joined by `;`; or `clear`.
        args: Vec<String>,
        /// For `walk`: meters a second.
        #[arg(long)]
        speed: Option<f64>,
    },
    /// Record what the device plays and say what it heard: how long, the peak level, the loudest frequency and where
    /// there was sound (an Android emulator; an iPhone and the Simulator are refused). `listen start`, then make the
    /// sound, then `listen stop` (the device sends a sound to the recorder when the sound begins, so one already
    /// playing is not heard); `listen 5` records 5 seconds from now (default 3, at most 30). `--out heard.wav` keeps
    /// the recording. No speech is read.
    Listen {
        /// `start`, `stop`, or how many seconds to record.
        what: Option<String>,
        /// Write the recording to this WAV file.
        #[arg(long)]
        out: Option<std::path::PathBuf>,
    },
    /// Fold or open a foldable Android emulator: `posture folded`, `half` or `open`. The screen changes as it does
    /// on a real foldable (the window's size, the display in use). Undo with `posture open`. A phone and the iOS
    /// Simulator are refused; so is an emulator that is not a foldable.
    Posture {
        /// `folded`, `half` or `open`.
        state: String,
    },
    /// Print the device's networks: which are up and by what (Wi-Fi, cellular, VPN), the default one, the app and
    /// user ids a VPN carries, DNS, and always-on VPN state (Android). `network offline`, `2g`, `3g` or `lte` puts
    /// an Android emulator on that network until `network clear`; `lossy` is refused (the emulator cannot lose
    /// packets). The iOS Simulator and a phone are refused: they use the computer's or their own network.
    Network {
        /// `offline`, `2g`, `3g`, `lte` or `lossy` to put an Android emulator on that network, `clear` to put it back.
        profile: Option<String>,
    },
    /// List the notifications the device is showing, newest first: app, title, text and age, without opening the
    /// shade (Android and the iOS Simulator).
    Notifications {
        /// Only this app's: a name or an id.
        #[arg(long)]
        app: Option<String>,
        /// How many to list (the default is 20).
        #[arg(long)]
        limit: Option<u32>,
    },
    /// Print the web page in front as text, whole, without scrolling (Android: Chrome, and the web views of debug builds).
    Page {
        /// Keep only lines containing one of these words, separated by `|`, ignoring case.
        #[arg(long)]
        grep: Option<String>,
        /// Print the whole page, however long.
        #[arg(long)]
        all: bool,
    },
    /// A system setting without its screen (Android 17): `setting find dark` lists keys and what each accepts
    /// (`find "dark theme|media volume"` runs several searches), `setting get <key>` reads one,
    /// `setting set <key> <value> [<key> <value>...]` writes and prints the values afterwards,
    /// `setting open <screen key>` shows a settings screen, and `setting restore [<key>...]` writes back what the
    /// keys (all of them without one) were before phonedriver first changed them on this device.
    Setting {
        /// What to do: `find`, `get`, `set`, `open` or `restore`.
        #[arg(value_parser = ["find", "get", "set", "open", "restore"])]
        action: String,
        /// Words to look for, the key, keys each followed by its new value, the screen's key, or the keys to restore.
        #[arg(required_if_eq_any = [("action", "find"), ("action", "get"), ("action", "set"), ("action", "open")])]
        args: Vec<String>,
        /// Write a setting the device marks as one its user must confirm, on a physical device.
        #[arg(long)]
        force: bool,
    },
    /// Copy one file to or from the device, or list what is there (Android). `files push cat.jpg` sends that file of
    /// the folder `PHONEDRIVER_FILES` names to the device's Pictures (pictures and videos) or Download folder;
    /// `files pull Download/report.pdf` brings a file under Download, Pictures or DCIM into that folder; `files list`
    /// prints the newest files of those three folders, and `files list DCIM/Camera` more of one. A transfer prints
    /// where the file is now, its size and its SHA-256, and a listing a path, a size and an age a file, never
    /// contents. Nothing is replaced on either side, a file is 64 MiB at most, and on a physical device each
    /// transfer and a listing need the human's approval.
    Files {
        /// `push` (to the device), `pull` (from it) or `list`.
        #[arg(value_parser = ["push", "pull", "list"])]
        action: String,
        /// For `push`, a file in the allowed folder; for `pull`, a path on the device such as `Download/a.pdf`;
        /// for `list`, one folder to see more of.
        name: Option<String>,
        /// Where a push goes instead of the folder its type picks: `photos` or `downloads`.
        #[arg(long, value_parser = ["photos", "downloads"])]
        to: Option<String>,
        /// The human approved this transfer on their own phone.
        #[arg(long)]
        autonomous: bool,
    },
    /// Print the device clipboard, or set it with `clipboard set <text>`.
    Clipboard {
        /// `get` (the default) or `set`.
        #[arg(value_parser = ["get", "set"])]
        action: Option<String>,
        /// The text for `set`.
        text: Option<String>,
    },
    /// Press a button or key: home, back, recents, notifications, lock, volume-up, volume-down, enter, hide-keyboard.
    /// `landscape` turns the screen on its side and `portrait` upright (on Android auto-rotate goes off).
    /// On an Android emulator, `fingerprint` touches the fingerprint sensor with the enrolled finger and
    /// `wrong-fingerprint` with another. On an iOS Simulator they show Face ID a face that matches or one that
    /// does not.
    Press {
        /// The key or button.
        key: String,
        /// Run it even when it commits a payment or another held action, without asking the human. Only when the user has granted full autonomy.
        #[arg(long)]
        autonomous: bool,
    },
    /// `press back`.
    #[command(hide = true)]
    Back,
    /// `press home`.
    #[command(hide = true)]
    Home,
    /// Wait for `settled`, for a text or `@ref` to appear, for `gone:<text>` (or `gone:@ref`) to leave the screen,
    /// for `vpn:up` or `vpn:down`, for `log:<text>` (`A|B` for either) to appear in a log line written from now on,
    /// for `notification:<text>`: a notification posted since this session's last action, for `request:<text>`: a
    /// request of the page whose path holds the text finished since the last action, or for a person:
    /// `human:"sign in" --until "Accounts"` tells them (a notification on this computer), sends the device nothing
    /// and ends when the text shows.
    Wait {
        /// `settled`, a text or `@ref` to appear, `gone:<text>` (or `gone:@ref`) to leave, `vpn:up`, `vpn:down`,
        /// `log:<text>`, `notification:<text>`, `request:<text>` or `human:<what the person is to do>`.
        condition: String,
        /// With `log:` or `notification:`, only this app's: its name or id.
        #[arg(long)]
        app: Option<String>,
        /// With `human:`, what ends the wait: a text or `@ref` to appear, or `gone:<text>`. Without it the wait
        /// ends when the screen is another one and has been still for 3 s.
        #[arg(long)]
        until: Option<String>,
    },
    /// Read the value the screen shows for a text or `@ref` (`check Total` prints `"Total" = "€24.99"`), and fail
    /// when it is not `--equals`. It touches nothing; as a step of a batch or a saved run it stops a run whose
    /// screen shows another value.
    Check {
        /// The text beside the value, or an `@ref`.
        target: String,
        /// Fail unless the value is this (case, width and runs of spaces aside).
        #[arg(long)]
        equals: Option<String>,
        /// A name for the value in the reply.
        #[arg(long = "as", value_name = "NAME")]
        name: Option<String>,
    },
    /// Run steps in order and print one diff at the end; stops at the first step that fails. Each step is a
    /// command line in quotes, such as `batch "tap @e3" "type hello --submit" "press enter"`.
    Batch {
        /// One command line per step, in quotes.
        steps: Vec<String>,
    },
    /// Standing orders for this session: what to do about interruptions you know are coming. `expect
    /// 'dismiss:"No thanks"' alerts:deny` sets them, `expect` lists them, `expect --clear` removes them. They apply to
    /// every action and are named in its reply.
    Expect {
        /// `dismiss:"<label>"` or `alerts:allow|deny|stop`. Setting replaces the orders in force.
        orders: Vec<String>,
        /// Remove the session's orders.
        #[arg(long)]
        clear: bool,
    },
    /// Give a lane of an Android device a user of its own, so one app runs under another account beside the main one. `release`
    /// removes it.
    Profile {
        #[command(subcommand)]
        command: crate::profile::ProfileCommand,
    },
    /// Give up this session's lease on the device.
    Release,
    /// Let the agent use the device again after the person stopped it (Volume Down twice on the phone, or Stop on the
    /// live page). Run it only on the person's word: in their terminal, or as their agent once they said to go on.
    Resume,

    /// Write the device's last minutes as a page, a text block and a steps file: the page holds the
    /// screen's video and each call with its reply, the screen it saw and where it touched; `phonedriver replay
    /// <file>` runs the steps file again, from the app's last launch with `--restart`.
    Why {
        /// The file to write; `why-<date>-<time>.html` (UTC) in the current folder by default.
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Print only the text to paste into an issue, and write no page; the steps file it names is written, and where
        /// is said on stderr.
        #[arg(long)]
        text: bool,
    },
    /// Write a bug report: the device and app with its build, the steps and what each replied, the screen now with the
    /// code line behind each element, the requests that failed and a steps file that replays the run. It is written to
    /// a folder here and sent nowhere.
    Bug {
        /// The folder to write; `bug-<date>-<time>` (UTC) in the current folder by default.
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Print the report as Markdown with the steps in it, and write no folder.
        #[arg(long)]
        md: bool,
        /// Keep only the last N steps in the steps file.
        #[arg(long, value_name = "N")]
        last: Option<usize>,
    },
    /// Run the daemon in the foreground or detached; `daemon stop` ends the running one.
    Daemon {
        #[command(subcommand)]
        command: Option<DaemonCommand>,
        /// Run detached from the terminal; the CLI starts the daemon this way when none is running.
        #[arg(long)]
        detach: bool,
        /// Keep observation text and text targets in the trace files.
        #[arg(long, env = "PHONEDRIVER_TRACE_FULL", value_parser = BoolishValueParser::new())]
        trace_full: bool,
        /// Keep a copy of every screenshot next to the trace file.
        #[arg(long, env = "PHONEDRIVER_TRACE_SCREENS", value_parser = BoolishValueParser::new())]
        trace_screens: bool,
        /// The host's side of the farm: speak the daemon's protocol on stdin and stdout, for `ssh host phonedriver daemon --stdio`.
        #[arg(long, conflicts_with = "detach")]
        stdio: bool,
        /// With `--stdio`: set NAME=VALUE for the daemon it starts (`phonedriver.toml` names them).
        #[arg(long, requires = "stdio", value_name = "NAME=VALUE")]
        env: Vec<String>,
    },
    /// Connect to every host in phonedriver.toml and keep the links up, so their devices work like local ones: `--device host/android:emulator-5554`.
    Up {
        /// The file to read, instead of the nearest phonedriver.toml.
        #[arg(long, value_name = "FILE")]
        config: Option<PathBuf>,
    },
    /// Close the links `up` made. The daemons on the hosts keep running and end on their own when idle.
    Down,
    /// Show each host of the farm: up or down, its version and devices, and why it is down.
    Status,
    /// Check adb, Android devices and their agent, Xcode, booted simulators and their runners, attached iPhones, and the daemon socket; each line says ok, warn or fail, with a fix. Emulators and Simulators that no live session holds are probed; a physical phone or tablet, or a device another session holds, is listed and left alone. With `--device`, only that device is probed.
    Doctor {
        /// Also probe physical phones and tablets, which are otherwise only listed. A device another live session holds is still left alone unless `--device` names it.
        #[arg(long)]
        all_devices: bool,
        /// Download Google's Android Platform-Tools (adb) when no adb is installed. Running it accepts Google's Android SDK License Agreement for the person, so an agent asks them first.
        #[arg(long)]
        install_adb: bool,
    },
    /// Pair an Android 11+ phone over Wi-Fi with a QR code.
    ///
    /// Shows a QR code. On the phone open Developer options > Wireless debugging > Pair device with QR code and scan it; the phone is paired and connected. Needs adb's mDNS and the phone on the same Wi-Fi; otherwise pair with the code (see docs/reference.md).
    #[cfg(feature = "android")]
    Pair,
    /// Make an Android phone reachable over any network, such as Tailscale.
    ///
    /// Runs `adb tcpip 5555` on the phone (USB or Wi-Fi), lists its addresses by interface and connects to the first that answers. adb then listens on every network the phone joins until it reboots, so use it only on networks you trust or with Tailscale; `adb usb` or a reboot turns it off.
    #[cfg(feature = "android")]
    Untether,
    /// Add phonedriver to every agent on this machine, then check the devices.
    ///
    /// Claude Code and Codex are asked with their own `mcp add`; Cursor, VS Code and Gemini CLI get the entry in their JSON file. An agent that already has it is left as it is. Run through `npx phonedriver init` the entry is `npx -y phonedriver mcp`, otherwise this binary.
    Init {
        /// Print what would be done and change nothing.
        #[arg(long)]
        dry_run: bool,
        /// Stop after the agents; do not run the doctor checks.
        #[arg(long)]
        register_only: bool,
        /// Also put the skill (what `phonedriver skill` prints) where each agent found reads a person's own skills.
        #[arg(long)]
        skill: bool,
    },
    /// From nothing to a phone that answers, in one command.
    ///
    /// Finds the connected devices; with none, starts the one `boot` lists first (a Simulator on a Mac, an Android virtual device elsewhere). Then the checks of `doctor`, the agents of `init`, and one snapshot. Anything that downloads, pairs, signs or changes a setting is asked first, with a default of no; without a terminal nothing is asked and `start` stops at the first question, naming the command that answers it.
    Start {
        /// Answer yes to the questions that are safe to answer for the person (see docs/reference.md); never to a download.
        #[arg(long)]
        yes: bool,
    },
    /// Say what changed between two screenshots, as text.
    ///
    /// With one file, the screen now is compared with it. Prints `same`, or the regions whose pixels differ and the text that differs in them (`~ "Save" → "Saved" at 130,208`), with the point to tap. Text is read from the pictures, so it works for any app.
    Compare {
        /// The earlier screenshot (PNG).
        before: PathBuf,
        /// The later screenshot. Without it, the screen now.
        after: Option<PathBuf>,
        /// Also write the later picture with the changed regions boxed.
        #[arg(long)]
        image: Option<PathBuf>,
    },
    /// Serve one page on this machine only, where you watch every phone as an agent drives it.
    ///
    /// Prints an address with a key in it; open that address in a browser on this machine. Nothing else on this machine or the network can use the page.
    Live {
        /// The port to listen on, on 127.0.0.1. By default one the system picks.
        #[arg(long, default_value_t = 0)]
        port: u16,
    },
    /// Serve the tools over MCP on stdio.
    Mcp,
    /// Serve an app's saved runs as MCP tools on stdio, beside the ordinary ones: each `paths/<APP>/<name>.steps`
    /// in this folder is a tool `name` whose arguments are the run's blanks (experimental).
    Expose {
        /// The app's id, as its folder under `paths/` is named.
        app: String,
        /// Print the tools, their arguments and the files they come from, and exit.
        #[arg(long)]
        list: bool,
    },
    /// Print SKILL.md, the instructions an agent reads before it uses phonedriver.
    Skill,
    /// Prepare a physical iOS device: `setup` checks the signing team, pairing, Developer Mode and the developer disk image; `wifi on` drops the cable; `register` adds a new device to the team.
    Ios {
        #[command(subcommand)]
        command: IosCommand,
    },
    /// Hold the screen to a condition and fail, naming what it shows instead, when it does not meet it: `assert text
    /// "Order placed"`, `no-text "Error"`, `value Total "€24.99"`, `screen "Cart"`, `pixels home.png`, `audit`, `net
    /// clean` or `net seen "/api/cart"`. It touches nothing; saved with the run, `replay` holds each step to it. `perf` and `storage` are refused: `assert` reads neither yet (`phonedriver perf` and `phonedriver storage <app>` show them).
    Assert {
        /// What to hold the screen to, and the text, target or file it takes.
        args: Vec<String>,
        /// With `pixels`: only this part of the screen, `x,y,width,height` in points.
        #[arg(long)]
        region: Option<String>,
        /// With `pixels`: the share of the picture, in percent, that may differ (default 0).
        #[arg(long)]
        tolerance: Option<f32>,
        /// With `pixels`: keep the screen as it is now as the baseline file.
        #[arg(long)]
        update: bool,
    },
    /// Find the first build that fails a saved run, by replaying it on builds from the oldest to the newest: the
    /// first must pass it and the last must fail it. `phonedriver bisect run.steps old.apk mid.apk new.apk`, or build
    /// each from git: `bisect run.steps --build './build.sh {rev}' --revs good..bad` (the command's last line is the
    /// built `.apk` or `.app`). Each replay installs the build on the device and runs with `--any-build`.
    Bisect {
        /// The steps file the newest build fails.
        file: PathBuf,
        /// The builds, oldest first: `.apk` files, or Simulator `.app` folders.
        builds: Vec<String>,
        /// Build each from a git revision: a shell command with `{rev}` in it whose last line of output is the file.
        #[arg(long, value_name = "COMMAND", requires = "revs")]
        build: Option<String>,
        /// The revisions to build, oldest first: `a,b,c`, or `good..bad` for `good` and every commit after it to `bad`.
        #[arg(long, value_delimiter = ',', requires = "build")]
        revs: Vec<String>,
        /// A value for `{{name}}` in the file's text, as `replay --var`.
        #[arg(long = "var", value_name = "NAME=VALUE", value_parser = parse_var)]
        vars: Vec<(String, String)>,
    },
    /// Print the version.
    Version,
    /// List the links an app answers (each is an address `open` takes, `*` where any path fits) and the components
    /// that answer an intent filter (Android, or the schemes of an iOS Simulator app's Info.plist). With `--fuzz`, send
    /// each link a fixed list of awkward inputs one at a time and say which ones crash the app: empty, very long, unicode, percent escapes, `../`, quotes, numbers at
    /// their limits, and missing or repeated query keys. It takes about 1.5 s an input.
    Routes {
        /// The app, by name or id; the one in front by default.
        app: Option<String>,
        /// Send each link the awkward inputs.
        #[arg(long)]
        fuzz: bool,
    },
    /// Say what an app costs the battery: the wake locks it holds, its CPU time and, on a phone that is not charging,
    /// the device's power estimate (Android; on iOS the CPU time only). `--begin` keeps the counters now and `drain` prints the cost since; with no baseline it
    /// sends the app home for `--idle` seconds (60 by default) and prints what it cost there.
    Drain {
        /// The app, by name or id; the one in front by default.
        app: Option<String>,
        /// Keep the counters now, to compare against.
        #[arg(long)]
        begin: bool,
        /// Send the app home for this many seconds and measure there, even when a baseline was kept.
        #[arg(long)]
        idle: Option<u64>,
    },
    /// Say what an app changed on disk: its preferences, files and SQLite tables (an Android debuggable app or
    /// emulator, or an iOS Simulator). `--begin` keeps the app's data as it is now; without it the changes since are printed. Values that
    /// look like secrets are shown as `•••` and their length. Nothing is written to this computer.
    Storage {
        /// The app, by name or id; the one in front by default.
        app: Option<String>,
        /// Keep the data as it is now, to compare against.
        #[arg(long)]
        begin: bool,
    },
    /// Print what the actions of this session cost the app in front: frames drawn, janky frames, the worst frame and
    /// memory, for the actions run under `--expect perf` (Android; on iOS the memory only). A reply names an action only
    /// when it was notable.
    Perf,
    /// Copy from one device to another: `beam --from sim:… --to emulator-5554` opens there the page Safari or Chrome
    /// shows here; `clipboard` copies the clipboard's text, and `screenshot` saves this screen in an Android emulator's
    /// pictures. Android, iOS Simulators and iPhones; no screenshot goes onto an Android phone, a Simulator or an
    /// iPhone.
    Beam {
        /// The device to copy from, by id or name.
        #[arg(long)]
        from: String,
        /// The device to copy to.
        #[arg(long)]
        to: String,
        /// What to copy (the default is `url`).
        #[arg(value_enum, default_value_t = crate::beam::Kind::Url, hide_default_value = true)]
        kind: crate::beam::Kind,
    },
    /// Watch one device and run a program of yours each time a condition comes true, so a spare phone on the desk is
    /// a trigger that stays on this computer: `watch-phone --on notification:code --run ./hook.sh` (Android
    /// emulators and the iOS Simulator). The program is started directly, with no shell, and reads what fired from
    /// the variables PHONEDRIVER_WATCH_KIND, _APP, _APP_NAME, _TITLE, _TEXT and _TIME_MS; PHONEDRIVER_DEVICE names
    /// the device. It fires once for each new notification, and once each time a text or an app comes; what is there
    /// at the start does not fire. Nothing is touched on the device. Ctrl-C ends it.
    WatchPhone {
        /// `notification`, `notification:<text>` (A|B for either), `text:<words>` to come on screen, or `app:<name
        /// or id>` to come to the front.
        #[arg(long, value_name = "CONDITION")]
        on: String,
        /// With `--on notification`, only this app's: its name or id.
        #[arg(long)]
        app: Option<String>,
        /// The program to run on each firing, one run at a time. Its arguments go after `--`.
        #[arg(long, value_name = "PROGRAM")]
        run: String,
        /// Arguments for the program.
        #[arg(last = true, value_name = "ARG")]
        args: Vec<String>,
    },
}

#[derive(Subcommand, Clone)]
pub(crate) enum RecipeCommand {
    /// The recipes built in and the ones pulled, each with the blanks it needs and the systems it was proven on.
    List,
    /// Replay a recipe in one call: `recipe run ios-safari-url --var url=https://example.com`.
    Run {
        /// A recipe as `recipe list` names it.
        name: String,
        /// A value for `{{name}}` in the recipe, as in `replay`.
        #[arg(long = "var", value_name = "NAME=VALUE", value_parser = parse_var)]
        vars: Vec<(String, String)>,
    },
    /// Clone a set of recipes from the git address you give, and nothing else, into `~/.phonedriver/recipes/<name>`.
    /// Only `.steps` and text files are taken, and a recipe may only drive the screen.
    Pull {
        /// The git address to clone: https, ssh, `git@` or `file`.
        url: String,
        /// The set's name; the address's last part without it.
        #[arg(long = "as", value_name = "NAME")]
        name: Option<String>,
    },
}

#[derive(Subcommand, Clone)]
pub(crate) enum DaemonCommand {
    /// Stop the running daemon and the iOS runners it started. Succeeds when none is running.
    Stop,
}

#[derive(Subcommand, Debug, Clone)]
pub enum IosCommand {
    /// Check the signing team and each attached device, and do what needs no one at the device: show the Developer Mode switch, mount the
    /// developer disk image with Xcode's tool (the only step that talks to Apple). Then build, install and start the runner, so the next command answers at once. Prints `ok` for steps already done.
    ///
    /// Without Xcode (Windows, Linux) there is no signing team: phonedriver mounts the image itself from Xcode's files and starts the runner you installed with Sideloadly.
    Setup {
        /// Without Xcode: download the image files once from github.com/doronz88/DeveloperDiskImage at a pinned commit, checked against pinned SHA-256 hashes.
        #[arg(long)]
        download_ddi: bool,
        /// Without Xcode: mount the image from this folder, which holds Xcode's BuildManifest.plist, Image.dmg and Image.dmg.trustcache.
        #[arg(long, value_name = "FOLDER")]
        ddi: Option<std::path::PathBuf>,
    },
    /// Add a device to the Apple developer account of the signing team and build the runner for it.
    ///
    /// Needed once for a device that team has never signed for; the error that asks for it says so. Xcode does the registration. An account holds 100 iPhones a year. With more than one device pass `--device ios:<udid>`.
    Register,
    /// Let a device answer this computer over Wi-Fi, so the cable can come off (`on`), or stop that (`off`).
    ///
    /// `on` needs the device on the cable once. It sets the switch Finder shows as "Show this iPhone when on Wi-Fi". The device then answers only computers it already trusts, on the networks it joins. With more than one device pass `--device ios:<udid>`.
    Wifi {
        /// `on` or `off`.
        #[arg(value_parser = ["on", "off"])]
        state: String,
    },
}

/// Why a command cannot run on a device of a farm host, or `None` when it goes to the host with its calls or names
/// no device. Every command is here, with no wildcard, so a new one is classed before it builds (D557).
fn stays_here(verb: &Verb) -> Option<&'static str> {
    match verb {
        Verb::Doctor { .. } => Some("`doctor` checks the machine it runs on"),
        Verb::Init { .. } | Verb::Start { .. } => Some("it sets up the machine it runs on"),
        #[cfg(feature = "android")]
        Verb::Pair | Verb::Untether => Some("it reaches the phone through this machine's adb"),
        Verb::Ios { .. } => Some("`ios` prepares an iPhone through this machine's Xcode and cable"),
        Verb::Boot { .. } | Verb::Fork { .. } => {
            Some("virtual devices are started and copied on the machine that holds them")
        }
        Verb::Devices
        | Verb::Daemon { .. }
        | Verb::Up { .. }
        | Verb::Down
        | Verb::Recipe { .. }
        | Verb::Heatmap { .. }
        | Verb::Status
        | Verb::Compare { .. }
        | Verb::Live { .. }
        | Verb::Skill
        | Verb::Version => None,
        Verb::DiffBuilds { .. } => Some("`diff-builds` installs builds from this machine's files"),
        Verb::Beam { .. } => Some("`beam` takes no farm host's device"),
        Verb::WatchPhone { .. } => Some("`watch-phone` takes no farm host's device"),
        Verb::Checkpoint { .. }
        | Verb::Rewind { .. }
        | Verb::Snapshot { .. }
        | Verb::Screenshot { .. }
        | Verb::Tap { .. }
        | Verb::Gesture { .. }
        | Verb::Drag { .. }
        | Verb::Pinch { .. }
        | Verb::Launch { .. }
        | Verb::Open { .. }
        | Verb::Apps { .. }
        | Verb::Swipe { .. }
        | Verb::Scroll { .. }
        | Verb::Where { .. }
        | Verb::Find { .. }
        | Verb::Type { .. }
        | Verb::Set { .. }
        | Verb::Clear { .. }
        | Verb::Shell { .. }
        | Verb::Save { .. }
        | Verb::Replay { .. }
        | Verb::Assert { .. }
        | Verb::Bisect { .. }
        | Verb::Dev { .. }
        | Verb::Teach { .. }
        | Verb::Ghost { .. }
        | Verb::Record { .. }
        | Verb::Demo { .. }
        | Verb::Env { .. }
        | Verb::Matrix { .. }
        | Verb::I18n { .. }
        | Verb::StoreShots { .. }
        | Verb::Shot { .. }
        | Verb::Logs { .. }
        | Verb::Network { .. }
        | Verb::Camera { .. }
        | Verb::Location { .. }
        | Verb::Listen { .. }
        | Verb::Posture { .. }
        | Verb::Notifications { .. }
        | Verb::Page { .. }
        | Verb::Setting { .. }
        | Verb::Files { .. }
        | Verb::Clipboard { .. }
        | Verb::Press { .. }
        | Verb::Back
        | Verb::Home
        | Verb::Wait { .. }
        | Verb::Check { .. }
        | Verb::Batch { .. }
        | Verb::Expect { .. }
        | Verb::Profile { .. }
        | Verb::Release
        | Verb::Resume
        | Verb::Why { .. }
        | Verb::Bug { .. }
        | Verb::Mcp
        | Verb::Expose { .. }
        | Verb::Perf
        | Verb::Storage { .. }
        | Verb::Drain { .. }
        | Verb::Routes { .. } => None,
    }
}

/// `host/device` split into the two, for a name of that shape.
fn of_a_host(device: &str) -> Option<(&str, &str)> {
    let (host, rest) = device.split_once('/')?;
    let named = !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    (named && !rest.is_empty()).then_some((host, rest))
}

pub fn run(cli: Cli) -> ExitCode {
    let Some(verb) = cli.command else {
        eprintln!("{}", usage());
        return ExitCode::from(2);
    };
    let positional = match &verb {
        Verb::Boot { name } => name.as_deref(),
        Verb::Fork { args, .. } => args.first().map(String::as_str),
        Verb::Beam { from, to, .. } => [from, to]
            .into_iter()
            .map(String::as_str)
            .find(|d| of_a_host(d).is_some()),
        _ => None,
    };
    if let Some(why) = stays_here(&verb)
        && let Some((host, rest)) = positional
            .and_then(of_a_host)
            .or_else(|| cli.device.as_deref().and_then(of_a_host))
    {
        eprintln!(
            "error: {why}, so it does not reach a device of the host `{host}`: run it on `{host}` itself, with `{rest}`"
        );
        return ExitCode::from(2);
    }
    match verb {
        Verb::Version => {
            println!("phonedriver {VERSION}");
            ExitCode::SUCCESS
        }
        Verb::Daemon {
            command: Some(DaemonCommand::Stop),
            ..
        } => stop_daemon(),
        Verb::Daemon {
            stdio: true, env, ..
        } => run_stdio(&env),
        Verb::Up { config } => crate::farm::report::up(config),
        Verb::Down => crate::farm::report::down(),
        Verb::Status => crate::farm::report::status(),
        Verb::Daemon {
            trace_full,
            trace_screens,
            ..
        } => run_daemon(TraceOptions {
            full: trace_full,
            screens: trace_screens,
        }),
        #[cfg(feature = "android")]
        Verb::Pair => crate::wireless::pair(),
        #[cfg(feature = "android")]
        Verb::Untether => crate::wireless::untether(cli.device.as_deref()),
        Verb::Mcp => crate::mcp::run(cli.device),
        Verb::Heatmap { traces, out } => {
            match crate::heatmap::run(&traces, &out, &socket::home().join("traces")) {
                Ok(text) => {
                    println!("{text}");
                    ExitCode::SUCCESS
                }
                Err(why) => {
                    eprintln!("error: {why}");
                    ExitCode::from(1)
                }
            }
        }
        Verb::Recipe {
            what: RecipeCommand::List,
        } => {
            println!("{}", crate::recipe::list(&socket::home()));
            ExitCode::SUCCESS
        }
        Verb::Recipe {
            what: RecipeCommand::Pull { url, name },
        } => match crate::recipe::pull(&socket::home(), &url, name.as_deref()) {
            Ok(text) => {
                println!("{text}");
                ExitCode::SUCCESS
            }
            Err(why) => {
                eprintln!("error: {why}");
                ExitCode::from(1)
            }
        },
        Verb::Expose { app, list } => crate::expose::run(cli.device, &app, list),
        Verb::Live { port } => crate::live::run(port),
        Verb::Compare {
            before,
            after: Some(after),
            image,
        } => {
            let compared = read_picture(&before).and_then(|b| {
                let a = read_picture(&after)?;
                compared(&b, &a, image.as_deref())
            });
            match compared {
                Ok(text) => {
                    println!("{text}");
                    ExitCode::SUCCESS
                }
                Err(why) => {
                    eprintln!("error: {why}");
                    ExitCode::from(1)
                }
            }
        }
        Verb::Init {
            dry_run,
            register_only,
            skill,
        } => crate::init::run(
            &socket::home(),
            cli.device.as_deref(),
            dry_run,
            register_only,
            skill,
        ),
        Verb::Start { yes } => {
            crate::start::run(&socket::home(), cli.device.as_deref(), yes, &cli.session)
        }
        Verb::Skill => {
            print!("{}", crate::init::SKILL);
            ExitCode::SUCCESS
        }
        Verb::Ios {
            command: IosCommand::Setup { download_ddi, ddi },
        } => {
            if crate::doctor::ios_setup(&socket::home(), download_ddi, ddi.as_deref()) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Verb::Ios {
            command: IosCommand::Register,
        } => {
            if crate::ios_wifi::register(&socket::home(), cli.device.as_deref()) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Verb::Ios {
            command: IosCommand::Wifi { state },
        } => {
            if crate::ios_wifi::run(&socket::home(), state == "on", cli.device.as_deref()) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Verb::Doctor {
            all_devices,
            install_adb,
        } => crate::doctor::run(
            &socket::home(),
            cli.device.as_deref(),
            all_devices,
            install_adb,
            cli.json,
        ),
        verb => {
            let secret = match secret_text(&verb) {
                Ok(s) => s,
                Err(message) => {
                    eprintln!("error: {message}");
                    return ExitCode::from(2);
                }
            };
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                eprintln!("error: cannot start the async runtime");
                return ExitCode::from(1);
            };
            let ask = match ask_env() {
                Ok(a) => a,
                Err(message) => {
                    eprintln!("error: {message}");
                    return ExitCode::from(2);
                }
            };
            let globals = Globals {
                device: cli.device,
                json: cli.json,
                no_settle: cli.no_settle,
                timeout: cli.timeout,
                expect_change: cli.expect_change,
                expect: cli
                    .expect
                    .into_iter()
                    .chain(cli.net.then(|| "net".to_string()))
                    .collect(),
                share: cli.share,
                display: display_mode(&cli.display),
                approval: None,
                approved: None,
                files: files_folder(),
                ask,
                folder: None,
                mcp: false,
            };
            if let Verb::Dev {
                artifact,
                path,
                once,
                vars,
                build,
            } = verb
            {
                let dev = crate::dev::Dev {
                    artifact,
                    path,
                    once,
                    vars,
                    build,
                };
                return rt.block_on(dev.run(&cli.session, &globals));
            }
            let printed = |out: &str| match globals.json {
                true => println!("{}", json_safe(out)),
                false => println!("{out}"),
            };
            match rt.block_on(execute(verb, secret, &cli.session, &globals)) {
                Ok(out) => {
                    printed(&out);
                    ExitCode::SUCCESS
                }
                Err(crate::client::Failure::Report(out)) => {
                    printed(&out);
                    ExitCode::from(1)
                }
                Err(f) => {
                    if globals.json
                        && let Some(failed) = f.assertions()
                    {
                        printed(&failed.to_string());
                    }
                    eprintln!("error: {}", f.message());
                    if let Some(h) = f.hint() {
                        eprintln!("hint: {h}");
                    }
                    if let Some(fault) = f.fault() {
                        eprintln!("{fault}");
                    }
                    if let Some(screen) = f.screen() {
                        eprintln!("{screen}");
                    }
                    ExitCode::from(f.exit_code())
                }
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct Globals {
    pub device: Option<String>,
    pub json: bool,
    pub no_settle: bool,
    pub timeout: Option<u64>,
    pub expect_change: Option<u64>,
    /// Standing orders for the call (decision D150).
    pub expect: Vec<String>,
    pub share: bool,
    pub display: DisplayMode,
    pub approval: Option<Approval>,
    /// The one folder `files` copies from and to, from `PHONEDRIVER_FILES`.
    pub files: Option<std::path::PathBuf>,
    /// What the human approved, so the daemon runs the action only if the screen still shows it (decision D104).
    pub approved: Option<crate::wire::Approved>,
    pub ask: Vec<Category>,
    /// Where `paths/` is looked for (decision D118): the MCP server's folder, else the working directory.
    pub folder: Option<PathBuf>,
    /// The call is the MCP server's.
    pub mcp: bool,
}

/// The opt-in categories of tap the human wants to be asked about, from `PHONEDRIVER_ASK` (decision D30). A name that
/// is not one of them is an error: a typo must not leave a category unguarded without saying so.
pub(crate) fn parse_ask(env: Option<&str>) -> Result<Vec<Category>, String> {
    let mut ask = Vec::new();
    for word in env.unwrap_or_default().split(',').map(str::trim) {
        if word.is_empty() {
            continue;
        }
        let Some(category) = Category::from_opt_in(word) else {
            let valid: Vec<_> = Category::OPT_IN.iter().map(|c| c.name()).collect();
            return Err(format!(
                "PHONEDRIVER_ASK has \"{word}\", which is not a category; use a comma list of {}",
                valid.join(", ")
            ));
        };
        if !ask.contains(&category) {
            ask.push(category);
        }
    }
    Ok(ask)
}

pub(crate) fn ask_env() -> Result<Vec<Category>, String> {
    parse_ask(std::env::var("PHONEDRIVER_ASK").ok().as_deref())
}

pub(crate) fn display_mode(name: &str) -> DisplayMode {
    if name == "hidden" {
        DisplayMode::Hidden
    } else {
        DisplayMode::Main
    }
}

pub(crate) fn put_display(params: &mut Value, display: DisplayMode) {
    if display == DisplayMode::Hidden {
        params["display"] = json!("hidden");
    }
}

/// The guard's answer that does not come from asking: `--autonomous`, or `PHONEDRIVER_GUARD=off` for the whole process.
fn guard_override(verb: &Verb, given: Option<Approval>, env: Option<&str>) -> Option<Approval> {
    let flag = matches!(
        verb,
        Verb::Tap {
            autonomous: true,
            ..
        } | Verb::Type {
            autonomous: true,
            ..
        } | Verb::Gesture {
            autonomous: true,
            ..
        } | Verb::Swipe {
            autonomous: true,
            ..
        } | Verb::Drag {
            autonomous: true,
            ..
        } | Verb::Pinch {
            autonomous: true,
            ..
        } | Verb::Scroll {
            autonomous: true,
            ..
        } | Verb::Clear {
            autonomous: true,
            ..
        } | Verb::Set {
            autonomous: true,
            ..
        } | Verb::Press {
            autonomous: true,
            ..
        } | Verb::Files {
            autonomous: true,
            ..
        }
    );
    if flag || guard_off(env) {
        Some(Approval::Autonomous)
    } else {
        given
    }
}

fn guard_off(env: Option<&str>) -> bool {
    env.is_some_and(|v| v.eq_ignore_ascii_case("off"))
}

/// `force` on a shell or setting call: the flag, or `PHONEDRIVER_GUARD=off`, with which the person turned off every
/// check that stands between the agent and a physical device.
fn forced(force: bool, env: Option<&str>) -> bool {
    force || guard_off(env)
}

fn guard_env() -> Option<String> {
    std::env::var("PHONEDRIVER_GUARD").ok()
}

/// The text of a `type --secret`, read before any connection is made so a usage error types nothing.
fn secret_text(verb: &Verb) -> Result<Option<String>, String> {
    let (text, secret) = match verb {
        Verb::Set { secret, .. } => return secret.as_ref().map(|_| read_secret()).transpose(),
        Verb::Type { text, secret, .. } => (text, secret),
        Verb::Shell {
            command, secret, ..
        } => (command, secret),
        _ => return Ok(None),
    };
    match (secret, text) {
        (true, Some(_)) => Err(
            "with --secret the text must come from stdin or PHONEDRIVER_SECRET, not from the command line (arguments show in `ps` and shell history)\nexample: echo -n \"$PW\" | phonedriver type --secret --into @e3".into(),
        ),
        (false, None) if matches!(verb, Verb::Shell { .. }) => Err("shell needs a command\nexample: phonedriver shell \"cmd uimode night yes\"".into()),
        (false, None) => Err("type needs the text to type\nexample: phonedriver type \"hello\" --into @e3".into()),
        (true, None) => read_secret().map(Some),
        (false, Some(_)) => Ok(None),
    }
}

fn read_secret() -> Result<String, String> {
    let text = match std::env::var("PHONEDRIVER_SECRET") {
        Ok(t) if !t.is_empty() => t,
        _ => {
            let mut buf = String::new();
            std::io::stdin()
                .read_to_string(&mut buf)
                .map_err(|e| format!("cannot read the secret from stdin: {e}"))?;
            buf
        }
    };
    secret_of(&text)
}

fn secret_of(text: &str) -> Result<String, String> {
    let secret = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text);
    if secret.is_empty() {
        return Err("the secret is empty: stdin gave nothing and PHONEDRIVER_SECRET is empty or not set; nothing was typed\nexample: echo -n \"$PW\" | phonedriver type --secret --into @e3".into());
    }
    Ok(secret.to_string())
}

fn blank_name(file: &std::path::Path) -> bool {
    file.to_string_lossy().trim().is_empty()
}

fn set_target(field: &str) -> Result<Value, Failure> {
    let target = parse_target(field);
    if target.get("point").is_some() {
        return Err(Failure::Local(format!(
            "`{field}` is a point, and a field is an element named by its text or its ref"
        )));
    }
    Ok(target)
}

pub fn parse_target(s: &str) -> Value {
    let body = s.strip_prefix('@').unwrap_or(s);
    if let Some(n) = body.strip_prefix('e')
        && !n.is_empty()
        && n.chars().all(|c| c.is_ascii_digit())
    {
        return json!({"ref": body});
    }
    if let Some((x, y)) = s.split_once(',')
        && let (Ok(x), Ok(y)) = (x.trim().parse::<f32>(), y.trim().parse::<f32>())
    {
        return json!({"point": {"x": x, "y": y}});
    }
    if let Some(id) = s.strip_prefix('#')
        && !id.is_empty()
        && !id.contains(char::is_whitespace)
    {
        return json!({"id": id, "text": s});
    }
    json!({"text": s})
}

async fn execute(
    verb: Verb,
    secret: Option<String>,
    session: &str,
    g: &Globals,
) -> Result<String, Failure> {
    if let Verb::WatchPhone { on, app, run, args } = verb {
        return watch_phone(session, g, crate::watchphone::Args { on, app, run, args }).await;
    }
    let mut client = Client::connect(session.to_string()).await?;
    let out = execute_with(&mut client, verb, secret, g).await?;
    if g.json {
        return Ok(out);
    }
    Ok(without_repeated_device_line(&mut client, out).await)
}

/// A CLI call is its own process, so the daemon remembers per session which device line was last shown. The agent
/// keeps every reply, so a line it already has is not printed again.
async fn without_repeated_device_line(client: &mut Client, out: String) -> String {
    let Some(at) = crate::wire::device_line_at(&out) else {
        return out;
    };
    let mut lines: Vec<&str> = out.lines().collect();
    if client.told(lines[at]).await.unwrap_or(false) {
        lines.remove(at);
        return lines.join("\n");
    }
    out
}

/// `params` with the device, the sharing and the display the command line asked for.
fn on_device(g: &Globals, mut params: Value) -> Value {
    if let Some(d) = &g.device {
        params["device"] = json!(d);
    }
    if g.share {
        params["share"] = json!(true);
    }
    put_display(&mut params, g.display);
    params
}

async fn watch_phone(
    session: &str,
    g: &Globals,
    asked: crate::watchphone::Args,
) -> Result<String, Failure> {
    let hidden = g.display == DisplayMode::Hidden;
    crate::watchphone::run(session, on_device(g, json!({})), asked, hidden, g.json).await
}

pub(crate) async fn execute_with(
    client: &mut Client,
    verb: Verb,
    secret: Option<String>,
    g: &Globals,
) -> Result<String, Failure> {
    client.late = None;
    let out = execute_verb(client, verb, secret, g).await?;
    Ok(match client.late.take() {
        Some(late) if !g.json && !out.ends_with(&late) => format!("{out}\n{late}"),
        _ => out,
    })
}

async fn execute_verb(
    client: &mut Client,
    verb: Verb,
    secret: Option<String>,
    g: &Globals,
) -> Result<String, Failure> {
    let with = |params: Value| on_device(g, params);
    let approval = guard_override(&verb, g.approval, guard_env().as_deref());
    let act = |action: Value| {
        let mut p = json!({"action": action, "settle": !g.no_settle});
        if let Some(a) = approval {
            p["approval"] = json!(a);
        }
        if let Some(shown) = &g.approved {
            p["approved"] = json!(shown);
        }
        if !g.ask.is_empty() {
            p["ask"] = json!(g.ask);
        }
        if let Some(t) = g.timeout {
            p["timeout_ms"] = json!(t);
        }
        if let Some(t) = g.expect_change {
            p["expect_change_ms"] = json!(t);
        }
        if !g.expect.is_empty() {
            p["expect"] = json!(g.expect);
        }
        with(p)
    };
    let verb = match verb {
        Verb::Launch {
            app,
            grant,
            restart,
            path: Some(name),
            vars,
            jump: _,
            source: _,
        } => {
            let folder = g.folder.as_deref().unwrap_or(".".as_ref());
            let found = client.call("build", with(json!({"app": app}))).await?;
            let id = found["app"].as_str().unwrap_or(&app);
            let shown = found["name"].as_str().unwrap_or(&app);
            let file = paths::file(folder, id, shown, &name).map_err(Failure::Local)?;
            let text = std::fs::read_to_string(&file)
                .map_err(|e| Failure::Local(format!("cannot read {}: {e}", file.display())))?;
            if !paths::opens(&text) {
                let open = json!({"kind": "launch", "app": id, "grant": grant, "restart": restart});
                client.call("act", act(open)).await?;
            }
            let down = Verb::Replay {
                file,
                from: 1,
                screens: None,
                vars,
                any_build: false,
                until: None,
                keep_going: false,
                heal: false,
                write: false,
                people: Vec::new(),
                profiles: Vec::new(),
                env: None,
                no_env: true,
                chaos: None,
                persona: Vec::new(),
            };
            return Box::pin(execute_with(client, down, None, g)).await;
        }
        other => other,
    };
    match verb {
        Verb::Devices => {
            let result = client.call("devices", json!({"device": g.device})).await?;
            if let Some(id) = &g.device {
                let listed = listed_names(&result);
                let listed: Vec<&str> = listed.iter().map(String::as_str).collect();
                with_default_device(String::new(), Some(id), &listed)?;
            }
            if g.json {
                return Ok(result.to_string());
            }
            let hiding = client.call("hidden", json!({})).await?;
            let hidden = hiding["count"].as_u64().unwrap_or(0);
            // What could be started is found by asking each running emulator its AVD name, the hidden ones too.
            let mut out = if result.as_array().is_some_and(Vec::is_empty) {
                if hidden > 0 {
                    "no devices".into()
                } else {
                    no_devices(&client.call("boot", json!({})).await?)
                }
            } else {
                let listed = listed_names(&result);
                let listed: Vec<&str> = listed.iter().map(String::as_str).collect();
                let saved = match &g.device {
                    Some(_) => None,
                    None => crate::start::remembered(&socket::home()),
                };
                with_default_device(
                    device_table(&result, saved.as_deref()),
                    g.device.as_deref(),
                    &listed,
                )?
            };
            if hidden > 0 {
                out.push_str(&format!(
                    "\n{hidden} {} hidden by the device list",
                    if hidden == 1 { "device" } else { "devices" }
                ));
                if let Some(n @ 1..) = hiding["unanswered"].as_u64() {
                    out.push_str(&format!(
                        " ({n} because it did not answer, so the list could not read its serial)"
                    ));
                }
            }
            Ok(out)
        }
        Verb::Boot { name } => {
            let result = client.call("boot", json!({"name": name})).await?;
            Ok(if g.json {
                result.to_string()
            } else {
                show_boot(&result)
            })
        }
        Verb::Checkpoint { args, app } => {
            let (action, name) = match args.as_slice() {
                [one] if one == "list" => ("list", None),
                [first, name] if first == "rm" => ("rm", Some(name.clone())),
                [name] if name != "rm" => ("save", Some(name.clone())),
                _ => {
                    return Err(Failure::Local(
                        "checkpoint takes a name to save, `list`, or `rm <name>`".into(),
                    ));
                }
            };
            let r = client
                .call(
                    "checkpoint",
                    with(json!({"action": action, "name": name, "app": app})),
                )
                .await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(match action {
                "list" => show_checkpoints(&r),
                _ => format!("ok {}", r["summary"].as_str().unwrap_or_default()),
            })
        }
        Verb::Rewind { name } => {
            let r = client
                .call(
                    "checkpoint",
                    with(json!({"action": "rewind", "name": name})),
                )
                .await?;
            show_action(&r, g.json)
        }
        Verb::Fork { args, n, stop, all } => {
            let (method, params) = match args.split_first() {
                Some((first, rest)) if first == "list" && rest.is_empty() => {
                    ("fork_list", json!({}))
                }
                Some((first, rest)) if first == "rm" => {
                    ("fork_rm", json!({"ids": rest, "all": all}))
                }
                Some((first, _)) if first == "list" => {
                    return Err(Failure::Local(
                        "fork list takes no device; `fork rm <id>` removes one".into(),
                    ));
                }
                _ => {
                    let device = args.first().cloned().or_else(|| g.device.clone());
                    ("fork", json!({"device": device, "n": n, "stop": stop}))
                }
            };
            let result = client.call(method, params).await?;
            Ok(if g.json {
                result.to_string()
            } else {
                show_fork(method, &result)
            })
        }
        Verb::Snapshot {
            diff,
            interactive,
            within,
            max_lines,
            pixels,
            audit,
            layout,
            all,
            source,
            save_fixture,
            fixture_dir,
        } => {
            let mut p = json!({
                "diff": diff, "interactive": interactive, "max_lines": max_lines, "pixels": pixels, "audit": audit, "layout": layout, "layout_all": all,
                "no_settle": g.no_settle, "elements": g.json, "capture": save_fixture.is_some(),
            });
            if source {
                p["source"] = json!(true);
                p["folder"] = json!(std::env::current_dir().ok());
            }
            if let Some(w) = within {
                p["within"] = json!(w.trim_start_matches('@'));
            }
            if let Some(t) = g.timeout {
                p["timeout_ms"] = json!(t);
            }
            let result = client.call("snapshot", with(p)).await?;
            let obs: Observation = decode(&result)?;
            if let Some(name) = save_fixture {
                save_fixture_files(client, &with(json!({})), &obs, &name, fixture_dir).await?;
            }
            if g.json {
                return Ok(result.to_string());
            }
            let mut out = if obs.text.is_empty() {
                "no change".to_string()
            } else {
                obs.text
            };
            if obs.empty {
                out.push('\n');
                out.push_str(EMPTY_SCREEN);
            }
            Ok(out)
        }
        Verb::Screenshot {
            file,
            output,
            marks,
            within,
            unlabeled,
            unexplained,
        } => {
            let output = output.or(file);
            let mut params = json!({"marks": marks, "unlabeled": unlabeled});
            if unexplained {
                params["unexplained"] = json!(true);
            }
            if let Some(w) = &within {
                params["within"] = parse_target(w);
            }
            if output.is_some() {
                params["inline"] = json!(true);
            }
            let result = client.call("screenshot", with(params)).await?;
            let shot: ScreenshotResult = decode(&result)?;
            let path = match (output, &shot.data_b64) {
                (Some(out), Some(data)) => {
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(data)
                        .map_err(|e| {
                            Failure::Local(format!("the daemon sent bad image data: {e}"))
                        })?;
                    std::fs::write(&out, bytes).map_err(|e| {
                        Failure::Local(format!("cannot write {}: {e}", out.display()))
                    })?;
                    out.display().to_string()
                }
                _ => shot.path.clone(),
            };
            if g.json {
                return Ok(result.to_string());
            }
            if let Some(refs) = &shot.unlabeled {
                return Ok(unlabeled_reply(refs, &shot, &path));
            }
            if let Some(parts) = &shot.unexplained {
                return Ok(unexplained_reply(parts, true));
            }
            let mut line = format!("{path} {}x{}", shot.width, shot.height);
            if let Some(o) = shot.origin {
                line.push_str(&format!(" from {},{}", o.x, o.y));
            }
            if let Some(n) = shot.marks {
                line.push_str(&format!(" · {}", plural(n.into(), "mark")));
            }
            Ok(line)
        }
        Verb::Compare {
            before,
            after: _,
            image,
        } => {
            let before = read_picture(&before).map_err(Failure::Local)?;
            let result = client
                .call("screenshot", with(json!({"marks": false, "inline": true})))
                .await?;
            let shot: ScreenshotResult = decode(&result)?;
            let now = base64::engine::general_purpose::STANDARD
                .decode(shot.data_b64.unwrap_or_default())
                .map_err(|e| Failure::Local(format!("the daemon sent bad image data: {e}")))?;
            let text = compared(&before, &now, image.as_deref()).map_err(Failure::Local)?;
            masked(client, &text).await
        }
        Verb::Wait {
            condition,
            app,
            until,
        } => {
            let mut p =
                json!({"condition": wait_asked(&condition, app.as_deref(), until.as_deref())?});
            if let Some(t) = g.timeout {
                p["timeout_ms"] = json!(t);
            }
            if let Some(t) = g.expect_change {
                p["expect_change_ms"] = json!(t);
            }
            let asking = condition
                .strip_prefix("human:")
                .filter(|_| std::io::stderr().is_terminal());
            let r = match asking {
                Some(what) => {
                    let total = g.timeout.unwrap_or(crate::wire::HANDOFF_TIMEOUT_MS);
                    counting(what.trim(), total, client.call("wait", with(p))).await?
                }
                None => client.call("wait", with(p)).await?,
            };
            show_action(&r, g.json)
        }
        verb @ Verb::Check { .. } => {
            let r = client.call("check", with(check_json(&verb))).await?;
            show_action(&r, g.json)
        }
        Verb::Assert {
            args,
            region,
            tolerance,
            update,
        } => {
            crate::assertion::run(
                client,
                &with,
                &args,
                (region.as_deref(), tolerance, update, g.timeout),
                g.json,
            )
            .await
        }
        verb @ (Verb::Tap { .. }
        | Verb::Gesture { .. }
        | Verb::Swipe { .. }
        | Verb::Drag { .. }
        | Verb::Pinch { .. }
        | Verb::Scroll { .. }
        | Verb::Launch { .. }
        | Verb::Open { .. }
        | Verb::Type { .. }
        | Verb::Clear { .. }
        | Verb::Press { .. }
        | Verb::Back
        | Verb::Home) => {
            let action = step_json(&verb, secret.as_deref())?;
            let r = client.call("act", act(action)).await?;
            let mut shown = show_action(&r, g.json)?;
            if matches!(verb, Verb::Launch { .. })
                && !g.json
                && let Some(app) = r["observation"]["header"]["app"]["id"].as_str()
                && let Some(line) = paths::listed(g.folder.as_deref().unwrap_or(".".as_ref()), app)
            {
                shown.push('\n');
                shown.push_str(&line);
            }
            if let Verb::Launch {
                app, jump: None, ..
            } = &verb
                && !g.json
                && !g.mcp
                && let Ok(jumps) = client.call("jumps", with(json!({"app": app}))).await
                && let Some(line) = jumps["line"].as_str()
            {
                shown.push('\n');
                shown.push_str(line);
            }
            Ok(shown)
        }
        Verb::Shell {
            command,
            grep,
            head,
            force,
            time_limit,
            secret: is_secret,
        } => {
            let command = secret.or(command).unwrap_or_default();
            let force = forced(force, guard_env().as_deref());
            let mut p = json!({"command": command, "settle": !g.no_settle, "force": force, "secret": is_secret});
            if let Some(v) = grep {
                p["grep"] = json!(v);
            }
            if let Some(v) = head {
                p["head"] = json!(v);
            }
            if let Some(v) = time_limit {
                p["time_limit_s"] = json!(v);
            }
            if let Some(t) = g.timeout {
                p["timeout_ms"] = json!(t);
            }
            if let Some(t) = g.expect_change {
                p["expect_change_ms"] = json!(t);
            }
            let r = client.call("shell", with(p)).await?;
            show_shell(&r, g.json)
        }
        Verb::Save { file, .. } if blank_name(&file) => Err(Failure::Local(
            "save needs a file name and this one is blank; nothing was saved".into(),
        )),
        Verb::Save { file, people } if !people.is_empty() => {
            save_scene(client, &with, &file, &people, g).await
        }
        Verb::Save { file, .. } => {
            let cannot =
                |e: std::io::Error| Failure::Local(format!("cannot write {}: {e}", file.display()));
            let r = client.call("journal", with(json!({"keep": true}))).await?;
            let mut steps = r["steps"].as_array().cloned().unwrap_or_default();
            name_secrets(&mut steps);
            let held = client.call("expect", json!({})).await?;
            keep_orders(&mut steps, &held["orders"], &g.expect).map_err(Failure::Local)?;
            if !steps.is_empty() {
                let done = steps.len();
                if let Some((app, _)) = paths::named(&file) {
                    let before = r["before"].as_array().map(Vec::as_slice);
                    steps.push(arrival(client, &with, &file, &app, &steps, before).await?);
                    if let Some(dir) = file.parent() {
                        std::fs::create_dir_all(dir).map_err(cannot)?;
                    }
                }
                store_steps(&file, &steps).map_err(cannot)?;
                client.call("journal", with(json!({"drop": done}))).await?;
            }
            if g.json {
                return Ok(
                    json!({"path": file, "steps": steps.len(), "over": r["over"]}).to_string(),
                );
            }
            Ok(show_saved(
                &file.display().to_string(),
                &steps,
                r["over"] == true,
            ))
        }
        Verb::Teach { stop: true, .. } => {
            let r = client.call("teach", with(json!({"stop": true}))).await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(stopped_words(r["steps"].as_u64().unwrap_or(0)))
        }
        Verb::Ghost { stop: true, .. } => {
            let r = client
                .call("teach", with(json!({"stop": true, "ghost": true})))
                .await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok("ok stopped the watching; the shell that began it writes the findings".into())
        }
        Verb::Ghost {
            out, steps, app, ..
        } => {
            ghost(
                client,
                &with,
                &out,
                steps.as_deref().map(steps_file),
                app,
                g.json,
            )
            .await
        }
        Verb::Teach { file, app, .. } => {
            let file =
                file.ok_or_else(|| Failure::Local("teach needs a file to save to".into()))?;
            teach(client, &with, steps_file(&file), app, g.json).await
        }
        Verb::Replay {
            file,
            from,
            screens,
            vars,
            any_build,
            until,
            keep_going,
            heal,
            write,
            people,
            profiles,
            env,
            no_env,
            chaos,
            persona,
        } => {
            if let Some((name, _)) = profiles
                .iter()
                .find(|(name, _)| people.iter().all(|(known, _)| known != name))
            {
                return Err(Failure::Local(format!(
                    "no step ran and no profile was made: `--profile {name}` is for a person of a scene, and no `--as {name}=<device>` binds {name}"
                )));
            }
            if !persona.is_empty() {
                if from != 1
                    || screens.is_some()
                    || any_build
                    || until.is_some()
                    || !people.is_empty()
                    || env.is_some()
                    || no_env
                    || chaos.is_some()
                {
                    return Err(Failure::Local(
                        "`--persona` replays the whole file once for each persona: it takes `--var` and nothing else of `replay`'s options".into(),
                    ));
                }
                return crate::matrix::run(
                    client,
                    g,
                    crate::matrix::Args {
                        file: steps_file(&file),
                        axes: Vec::new(),
                        on: Vec::new(),
                        text: false,
                        keep: Vec::new(),
                        out: None,
                        vars,
                        personas: persona,
                        layout: false,
                        all: false,
                    },
                )
                .await;
            }
            if !people.is_empty()
                && g.device.is_some()
                && std::env::var("PHONEDRIVER_DEVICE").ok() != g.device
            {
                return Err(Failure::Local(
                    "`--as` gives each person of the scene a device: leave out `--device`".into(),
                ));
            }
            let mut run = Replay::read(&steps_file(&file), from, vars)?;
            run.folder = g.folder.clone();
            run.people = people;
            run.screens = screens;
            run.any_build = any_build;
            run.until = until;
            run.keep_going = keep_going;
            run.heal = heal;
            run.write = write;
            if let Some(spec) = &chaos {
                let id = client.call("device", with(json!({}))).await?["device"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                if !id.starts_with("android:emulator-") {
                    return Err(Failure::Local(
                        "--chaos shakes an Android emulator only: an iPhone is its owner's, and the iOS Simulator has no rotation, memory warning or network switch that phonedriver can send and put back. `matrix` and `env` run on both".into(),
                    ));
                }
                run.chaos = Some(crate::chaos::parse(spec).map_err(Failure::Local)?);
            }
            let chosen = crate::envfile::chosen(&steps_file(&file), env.as_deref(), no_env)
                .map_err(Failure::Local)?;
            let profiles = match crate::scene::bind(
                &run.file,
                &run.names,
                &run.people,
                client,
                &with,
            )
            .await?
            {
                Some(cast) if !profiles.is_empty() => {
                    Some(crate::profile::for_a_run(&cast, &profiles, client, &with).await?)
                }
                _ => None,
            };
            let played = match chosen {
                None => {
                    let played = run.play(client, &act, &with, g.json).await;
                    with_chaos_line(played, &run, g.json)
                }
                Some((pinned, pairs)) => {
                    match pin_for_a_run(client, &with, &pinned, &pairs).await {
                        Ok(pin) => {
                            let played = run.play(client, &act, &with, g.json).await;
                            let played = with_chaos_line(played, &run, g.json);
                            let back = put_back_after_a_run(client, &with).await;
                            with_env_lines(played, &pin, back, g.json)
                        }
                        Err(e) => Err(e),
                    }
                }
            };
            match profiles {
                Some(made) => made.finish(played, client, &with, g.json).await,
                None => played,
            }
        }
        Verb::Env {
            action,
            pairs,
            from,
            save,
        } => env_verb(client, &with, action, pairs, from, save, g.json).await,
        Verb::Recipe {
            what: RecipeCommand::Run { name, vars },
        } => {
            let recipe = crate::recipe::find(&socket::home(), &name).map_err(Failure::Local)?;
            let id = client.call("device", with(json!({}))).await?;
            crate::recipe::fits(&recipe, id["device"].as_str().unwrap_or_default())
                .map_err(Failure::Local)?;
            let run = Replay::parse(&format!("recipe {}", recipe.name), &recipe.text, 1, vars)?;
            run.play(client, &act, &with, g.json).await
        }
        Verb::StoreShots {
            file,
            sizes,
            locales,
            out,
            vars,
        } => {
            crate::storeshots::run(
                client,
                g,
                crate::storeshots::Args {
                    file: steps_file(&file),
                    sizes,
                    locales,
                    out,
                    vars,
                },
            )
            .await
        }
        Verb::Shot { name } => {
            client.call("mark", with(json!({"name": name}))).await?;
            Ok(format!(
                "ok marked shot \"{name}\": `save` keeps it as a step, and `store-shots` takes the picture there"
            ))
        }
        Verb::Matrix {
            file,
            locale,
            theme,
            font,
            size,
            tz,
            clock,
            on,
            text,
            keep,
            layout,
            all,
            out,
            vars,
        } => {
            let axes: crate::matrix::Axes = [
                ("locale", locale),
                ("theme", theme),
                ("font", font),
                ("size", size),
                ("tz", tz),
                ("clock", clock),
            ]
            .into_iter()
            .filter(|(_, v)| !v.is_empty())
            .collect();
            let mut args = matrix_args(file, axes, on, text, keep, out, vars)?;
            args.layout = layout;
            args.all = all;
            crate::matrix::run(client, g, args).await
        }
        Verb::DiffBuilds {
            file,
            old,
            new,
            runs,
            out,
            vars,
        } => {
            let args = crate::diffbuilds::Args {
                file,
                old,
                new,
                runs,
                out,
                vars,
            };
            crate::diffbuilds::run(client, &g.device, args).await
        }
        Verb::I18n {
            file,
            locales,
            on,
            keep,
            out,
            vars,
        } => {
            let axes: crate::matrix::Axes = vec![("locale", locales)];
            crate::matrix::run(
                client,
                g,
                matrix_args(file, axes, on, true, keep, out, vars)?,
            )
            .await
        }
        Verb::Bisect {
            file,
            builds,
            build,
            revs,
            vars,
        } => {
            let file = steps_file(&file);
            let options = crate::bisect::Options {
                file: &file,
                builds: &builds,
                build: build.as_deref(),
                revs: &revs,
                vars: &vars,
            };
            crate::bisect::run(client, &act, &with, options, g.json).await
        }
        Verb::Record { action, output } => {
            let mut params = json!({"action": action});
            if let Some(out) = output {
                if action == "stop" {
                    return Err(Failure::Local(
                        "`record stop` takes no file: the recording goes where `record start` said"
                            .into(),
                    ));
                }
                let path = std::path::absolute(&out).map_err(|e| {
                    Failure::Local(format!("cannot resolve {}: {e}", out.display()))
                })?;
                params["path"] = json!(path);
            }
            let r = client.call("record", with(params)).await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(show_record(&r))
        }
        Verb::Demo { action } => {
            let r = client
                .call("demo", with(json!({ "action": action })))
                .await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(r["line"].as_str().unwrap_or_default().to_string())
        }
        Verb::Logs {
            app,
            grep,
            head,
            since,
            net,
            failed,
            paths,
        } => {
            let r = client
                .call(
                    "logs",
                    with(
                        json!({"app": app, "grep": grep, "head": head, "since_s": since, "net": net, "failed": failed, "paths": paths}),
                    ),
                )
                .await?;
            if g.json {
                return Ok(r.to_string());
            }
            if net {
                return Ok(show_requests(&r, failed));
            }
            Ok(show_logs(&r, since.unwrap_or(60)))
        }
        Verb::Network { profile } => {
            let params = match profile.as_deref() {
                Some("clear") => json!({"clear": true}),
                Some(name) => json!({"profile": name}),
                None => json!({}),
            };
            let r = client.call("network", with(params)).await?;
            if g.json {
                return Ok(r.to_string());
            }
            match profile {
                Some(_) => Ok(format!("ok {}", r["summary"].as_str().unwrap_or_default())),
                None => Ok(show_network(&r)),
            }
        }
        Verb::WatchPhone { on, app, run, args } => {
            watch_phone(
                client.session(),
                g,
                crate::watchphone::Args { on, app, run, args },
            )
            .await
        }
        Verb::Beam { from, to, kind } => {
            let ends = crate::beam::Ends {
                from: &from,
                to: &to,
                share: g.share,
            };
            crate::beam::run(client, ends, kind, g.json).await
        }
        Verb::Camera { action, what, from } => {
            let params = match (action.as_str(), what, from) {
                ("clear", None, None) => json!({"clear": true}),
                ("show", Some(what), None) => match what.strip_prefix("qr:") {
                    Some(text) => json!({"qr": text}),
                    None => {
                        let bytes = std::fs::read(&what)
                            .map_err(|e| Failure::Local(format!("cannot read {what}: {e}")))?;
                        json!({"image_b64": base64::engine::general_purpose::STANDARD.encode(bytes)})
                    }
                },
                ("show", None, Some(from)) => {
                    let image = screen_of(client, json!(from)).await?;
                    json!({"image_b64": image, "from": from})
                }
                _ => {
                    return Err(Failure::Local(
                        "camera takes `show` and a PNG file, `qr:TEXT` or `--from <device>`, or `clear`".into(),
                    ));
                }
            };
            let r = client.call("camera", with(params)).await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(format!("ok {}", r["summary"].as_str().unwrap_or_default()))
        }
        Verb::Location { args, speed } => {
            let params = match args.as_slice() {
                [clear] if clear == "clear" && speed.is_none() => json!({"clear": true}),
                [walk, route] if walk == "walk" => {
                    let text = if std::path::Path::new(route).is_file() {
                        std::fs::read_to_string(route)
                            .map_err(|e| Failure::Local(format!("cannot read {route}: {e}")))?
                    } else if route.to_ascii_lowercase().ends_with(".gpx") {
                        return Err(Failure::Local(format!("{route} is not a file here")));
                    } else {
                        route.clone()
                    };
                    json!({"route": text, "speed": speed})
                }
                [at] if speed.is_none() => json!({"at": at}),
                _ => {
                    return Err(Failure::Local(
                        "location takes `latitude,longitude`, `walk` and a GPX file or places joined by `;` (with `--speed`), or `clear`".into(),
                    ));
                }
            };
            let r = client.call("location", with(params)).await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(format!("ok {}", r["summary"].as_str().unwrap_or_default()))
        }
        Verb::Listen { what, out } => {
            let mut params = json!({"wav": out.is_some()});
            match what.as_deref() {
                None => {}
                Some("start") => params["start"] = json!(true),
                Some("stop") => params["stop"] = json!(true),
                Some(text) => {
                    params["seconds"] = json!(text.parse::<f64>().map_err(|_| {
                        Failure::Local("listen takes `start`, `stop` or a number of seconds".into())
                    })?);
                }
            }
            let r = client.call("listen", with(params)).await?;
            let mut said = r["summary"].as_str().unwrap_or_default().to_string();
            if let Some(path) = out {
                let wav = base64::engine::general_purpose::STANDARD
                    .decode(r["wav_b64"].as_str().unwrap_or_default())
                    .map_err(|e| Failure::Local(format!("the recording is not valid: {e}")))?;
                std::fs::write(&path, wav)
                    .map_err(|e| Failure::Local(format!("cannot write {}: {e}", path.display())))?;
                said = format!("{said} · saved {}", path.display());
            }
            if g.json {
                let mut r = r;
                r.as_object_mut().map(|o| o.remove("wav_b64"));
                return Ok(r.to_string());
            }
            Ok(format!("ok {said}"))
        }
        Verb::Posture { state } => {
            let r = client
                .call("posture", with(json!({"state": state})))
                .await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(format!("ok {}", r["summary"].as_str().unwrap_or_default()))
        }
        Verb::Notifications { app, limit } => {
            let r = client
                .call("notifications", with(json!({"app": app, "limit": limit})))
                .await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(show_notifications(&r))
        }
        Verb::Page { grep, all } => {
            let r = client
                .call("page", with(json!({"grep": grep, "all": all})))
                .await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(show_page(&r, grep.as_deref()))
        }
        Verb::Setting {
            action,
            args,
            force,
        } => {
            let force = forced(force, guard_env().as_deref());
            let mut p = match (action.as_str(), args.as_slice()) {
                ("find", words) => json!({"find": words.join(" ")}),
                ("get", [key]) => json!({"key": key}),
                ("set", [key, value]) => json!({"key": key, "value": value, "force": force}),
                ("set", pairs) if pairs.len() % 2 == 0 => {
                    let values: serde_json::Map<String, Value> = pairs
                        .chunks(2)
                        .map(|pair| (pair[0].clone(), json!(pair[1])))
                        .collect();
                    json!({"values": values, "force": force})
                }
                ("open", [screen]) => json!({"open": screen}),
                ("restore", keys) => json!({"restore": keys, "force": force}),
                ("get", _) => return Err(Failure::Local("setting get takes one key".into())),
                ("set", _) => {
                    return Err(Failure::Local(
                        "setting set takes keys, each followed by its value\nexample: phonedriver setting set dark_ui_mode/dark_ui_activated true".into(),
                    ));
                }
                _ => return Err(Failure::Local("setting open takes one screen key".into())),
            };
            p["settle"] = json!(!g.no_settle);
            if let Some(t) = g.timeout {
                p["timeout_ms"] = json!(t);
            }
            if let Some(t) = g.expect_change {
                p["expect_change_ms"] = json!(t);
            }
            let r = client.call("setting", with(p)).await?;
            show_setting(&r, &args.join(" "), g.json)
        }
        verb @ Verb::Set { .. } => {
            let step = step_json(&verb, secret.as_deref())?;
            run_batch(client, vec![step], g, &Earlier::default()).await
        }
        Verb::Batch { steps } => {
            let steps = steps
                .iter()
                .enumerate()
                .map(|(i, line)| {
                    parse_step_line(line)
                        .map_err(|why| Failure::Local(format!("step {}: {why}", i + 1)))
                })
                .collect::<Result<Vec<_>, _>>()?;
            run_batch(client, steps, g, &Earlier::default()).await
        }
        Verb::Apps {
            action: Some(action),
            target,
            permissions,
            file,
        } => {
            let target = target
                .ok_or_else(|| Failure::Local(format!("apps {action} needs an app or a path")))?;
            let p = if action == "install" {
                json!({"action": action, "path": target})
            } else if action == "notify" {
                let payload = match (file, permissions.as_slice()) {
                    (Some(path), []) => std::fs::read_to_string(&path).map_err(|e| {
                        Failure::Local(format!("cannot read {}: {e}", path.display()))
                    })?,
                    (None, [json]) => json.clone(),
                    _ => {
                        return Err(Failure::Local(
                            "apps notify needs the push notification as JSON: the `payload` field over MCP, one quoted argument or `--file payload.json` on the command line".into(),
                        ));
                    }
                };
                json!({"action": action, "app": target, "payload": payload})
            } else {
                json!({"action": action, "app": target, "permissions": permissions})
            };
            let p = from_here(p, g.folder.as_deref())?;
            let r = client.call("app", with(p)).await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(format!("ok {}", r["summary"].as_str().unwrap_or_default()))
        }
        Verb::Apps { .. } => {
            let r = client.call("apps", with(json!({}))).await?;
            if g.json {
                return Ok(r.to_string());
            }
            let apps = r.as_array().cloned().unwrap_or_default();
            Ok(apps
                .iter()
                .map(|a| {
                    format!(
                        "{}  {}",
                        a["name"].as_str().unwrap_or_default(),
                        a["id"].as_str().unwrap_or_default()
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"))
        }
        Verb::Where { target } => {
            let p =
                json!({"target": parse_target(&target), "folder": std::env::current_dir().ok()});
            let r = client.call("where", with(p)).await?;
            Ok(if g.json {
                r.to_string()
            } else {
                r["line"].as_str().unwrap_or_default().to_string()
            })
        }
        Verb::Find { text, role } => {
            let mut p = json!({"text": text});
            if let Some(role) = role {
                p["role"] = role_json(&role)?;
            }
            let r = client.call("find", with(p)).await?;
            if g.json {
                return Ok(r.to_string());
            }
            let lines: Vec<&str> = r
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            Ok(if lines.is_empty() {
                format!(
                    "no match on this screen\nhint: `phonedriver scroll down --until {text:?}` looks further down the list"
                )
            } else {
                lines.join("\n")
            })
        }
        Verb::Files {
            action, name, to, ..
        } => {
            let mut p = json!({});
            match (action.as_str(), &name) {
                ("list", None) => {}
                (_, Some(name)) => p[action.as_str()] = json!(name),
                (_, None) => {
                    return Err(Failure::Local(format!(
                        "files {action} needs the file: `files {action} <name>`"
                    )));
                }
            }
            if let Some(to) = to {
                p["to"] = json!(to);
            }
            if let Some(folder) = &g.files {
                p["folder"] = json!(folder);
            }
            if let Some(a) = approval {
                p["approval"] = json!(a);
            }
            if let Some(shown) = &g.approved {
                p["approved"] = json!(shown);
            }
            let r = client.call("files", with(p)).await?;
            if g.json {
                return Ok(r.to_string());
            }
            if let Some(files) = r["files"].as_array() {
                return Ok(listed(files, &r, name.as_deref()));
            }
            let text = |name: &str| r[name].as_str().unwrap_or_default();
            let (from, to) = match r["pushed"].as_str() {
                Some(name)
                    if r["to"] == "photos" && text("device_path").starts_with("/sdcard/") =>
                {
                    (
                        name.to_string(),
                        format!("{}, where the gallery shows it", text("device_path")),
                    )
                }
                Some(name) => (name.to_string(), text("device_path").to_string()),
                None => (
                    text("pulled").to_string(),
                    format!("{} in the allowed folder", text("file")),
                ),
            };
            Ok(format!(
                "ok copied {from} to {to} · {} bytes · sha256 {}",
                r["bytes"],
                text("sha256")
            ))
        }
        Verb::Clipboard { action, text } => {
            let mut p = json!({});
            if action.as_deref() == Some("set") {
                let text = text
                    .ok_or_else(|| Failure::Local("clipboard set needs the text to set".into()))?;
                p["set"] = json!(text);
            }
            let r = client.call("clipboard", with(p)).await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(match r["text"].as_str() {
                Some(t) => t.to_string(),
                None if action.as_deref() == Some("set") => "ok clipboard set".into(),
                None => String::new(),
            })
        }
        Verb::Expect { orders, clear } => {
            let params = match (clear, orders.is_empty()) {
                (true, true) => json!({"clear": true}),
                (false, false) => json!({"set": orders}),
                (false, true) => json!({}),
                (true, false) => {
                    return Err(Failure::Local(
                        "expect takes orders to set or --clear, not both".into(),
                    ));
                }
            };
            let r = client.call("expect", params).await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(show_orders(&r, clear, !orders.is_empty()))
        }
        Verb::Why { output, text } => {
            let d = client.call("why", with(json!({}))).await?;
            if d["calls"].as_array().is_none_or(Vec::is_empty) {
                return Err(Failure::Local(format!(
                    "nothing was kept for {}: the daemon keeps a device's last 30 s while it holds the device, so run `phonedriver why` within 30 s of what went wrong",
                    d["device"].as_str().unwrap_or("the device")
                )));
            }
            let mut d = d;
            let path = output.unwrap_or_else(|| {
                PathBuf::from(crate::why::default_name(d["now"].as_u64().unwrap_or(0)))
            });
            let (mut steps, from_launch) = crate::why::replay_steps(&d);
            let mut written = None;
            if !steps.is_empty() {
                name_secrets(&mut steps);
                let file = path.with_extension("steps");
                store_steps(&file, &steps)
                    .map_err(|e| Failure::Local(format!("cannot write {}: {e}", file.display())))?;
                d["replay"] = json!({"file": file.file_name().map(|n| n.to_string_lossy()),
                    "steps": steps.len(), "from_launch": from_launch, "notes": replay_notes(&steps)});
                written = Some(file);
            }
            let folders = [
                (crate::daemon::socket::home(), "<phonedriver home>"),
                (std::env::home_dir().unwrap_or_default(), "~"),
            ]
            .map(|(f, words)| (f.display().to_string(), words));
            let d = crate::why::shared(&d, &folders);
            if text {
                if let Some(file) = &written {
                    eprintln!("wrote {}", file.display());
                }
                return Ok(crate::why::report(&d).trim_end().to_string());
            }
            let bytes = crate::why::write(&path, &d)
                .map_err(|e| Failure::Local(format!("cannot write {}: {e}", path.display())))?;
            if g.json {
                return Ok(json!({"path": path, "bytes": bytes, "seconds": crate::why::span_s(&d),
                    "calls": d["calls"].as_array().map_or(0, Vec::len), "crashes": crate::why::crashes(&d),
                    "video": !d["video"].is_null()})
                .to_string());
            }
            Ok(crate::why::wrote(&path, written.as_deref(), &d, bytes))
        }
        Verb::Bug { output, md, last } => {
            let mut d = client.call("why", with(json!({}))).await?;
            if d["calls"].as_array().is_none_or(Vec::is_empty) {
                return Err(Failure::Local(format!(
                    "nothing was kept for {}: the daemon keeps a device's last calls while it holds the device, so run `phonedriver bug` in the session that met the bug",
                    d["device"].as_str().unwrap_or("the device")
                )));
            }
            let (mut steps, from_launch) = crate::why::replay_steps(&d);
            let all = steps.len();
            if let Some(n) = last.filter(|n| *n < all) {
                steps.drain(..all - n);
                crate::why::keep_last(&mut d, n);
            }
            name_secrets(&mut steps);
            if !steps.is_empty() {
                d["replay"] = json!({"file": "steps.steps", "steps": steps.len(),
                    "from_launch": from_launch && steps.len() == all, "notes": replay_notes(&steps)});
            }
            let folders = [
                (crate::daemon::socket::home(), "<phonedriver home>"),
                (std::env::home_dir().unwrap_or_default(), "~"),
            ]
            .map(|(f, words)| (f.display().to_string(), words));
            let (id, named) = (d["device"].clone(), d["named"].clone());
            let d = crate::why::shared(&d, &folders);
            let shot = match client
                .call("screenshot", with(json!({"marks": false, "inline": true})))
                .await
            {
                Ok(r) => decode::<ScreenshotResult>(&r)
                    .ok()
                    .and_then(|s| s.data_b64)
                    .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok()),
                Err(_) => None,
            };
            let screen = match client
                .call(
                    "snapshot",
                    with(json!({"source": true, "folder": std::env::current_dir().ok()})),
                )
                .await
            {
                Ok(r) => decode::<Observation>(&r).ok().map(|o| o.text),
                Err(_) => None,
            };
            let requests = client
                .call(
                    "logs",
                    with(json!({"net": true, "failed": true, "head": 20})),
                )
                .await
                .ok()
                .map(|r| show_requests(&r, true));
            let steps_text: String = steps.iter().map(|s| format!("{s}\n")).collect();
            let seen = crate::why::shared(
                &json!({"device": id, "named": named, "screen": screen, "requests": requests}),
                &folders,
            );
            let extra = crate::bug::Extras {
                screen: seen["screen"].as_str().map(str::to_string),
                requests: seen["requests"].as_str().map(str::to_string),
                steps: (md && !steps.is_empty()).then(|| steps_text.clone()),
            };
            let report = masked(client, &crate::bug::markdown(&d, &extra)).await?;
            if md {
                return Ok(report.trim_end().to_string());
            }
            let dir = output.unwrap_or_else(|| {
                PathBuf::from(crate::bug::default_dir(d["now"].as_u64().unwrap_or(0)))
            });
            let write = |name: &str, bytes: &[u8]| {
                stage(&dir.join(name), bytes).map_err(|e| {
                    Failure::Local(format!("cannot write {}: {e}", dir.join(name).display()))
                })
            };
            std::fs::create_dir_all(&dir)
                .map_err(|e| Failure::Local(format!("cannot write {}: {e}", dir.display())))?;
            write("README.md", report.as_bytes())?;
            let mut files = vec!["README.md"];
            if !steps.is_empty() {
                write("steps.steps", steps_text.as_bytes())?;
                files.push("steps.steps");
            }
            if let Some(png) = &shot {
                write("screen.png", png)?;
                files.push("screen.png");
            }
            if g.json {
                return Ok(json!({"folder": dir, "files": files, "steps": steps.len()}).to_string());
            }
            Ok(format!(
                "ok wrote {} ({}) · {} · nothing was sent anywhere",
                dir.display(),
                files.join(", "),
                plural(steps.len() as u64, "step")
            ))
        }
        Verb::Release => {
            let r = client.call("release", with(json!({}))).await?;
            if g.json {
                return Ok(r.to_string());
            }
            let left: Vec<String> = r["settings_changed"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|l| {
                    let text = |name: &str| l[name].as_str().unwrap_or_default();
                    format!("{} = {} (was {})", text("key"), text("set"), text("was"))
                })
                .collect();
            let mut text = if left.is_empty() {
                "released".to_string()
            } else {
                format!(
                    "released\nsettings phonedriver changed and has not put back: {}\n`setting restore` writes them back; leave them when the change was the task",
                    left.join(", ")
                )
            };
            if let Some(path) = r["recording_ended"]["path"].as_str() {
                text.push_str(&format!(
                    "\nthe recording ended with the release and is saved to {path}; `record stop` prints its details"
                ));
            }
            let (removed, left) = crate::profile::ended(&r);
            for line in removed.iter().chain(&left) {
                text.push('\n');
                text.push_str(line);
            }
            if left.is_empty() {
                Ok(text)
            } else {
                Err(Failure::Local(text))
            }
        }
        Verb::Profile { command } => crate::profile::verb(client, &with, command, g.json).await,
        Verb::Resume => {
            // On Windows, asking the MCP server's stdin whether it is a terminal waits for the server's own pending read.
            let mcp = crate::client::DOING.try_with(|_| ()).is_ok();
            let how = if !mcp && std::io::stdin().is_terminal() && std::io::stderr().is_terminal() {
                "terminal"
            } else {
                "agent"
            };
            let mut p = json!({"how": how});
            if let Some(a) = g.approval {
                p["approval"] = json!(a);
            }
            if let Some(shown) = &g.approved {
                p["approved"] = json!(shown);
            }
            let r = client.call("resume", with(p)).await?;
            if g.json {
                return Ok(r.to_string());
            }
            let device = r["device"].as_str().unwrap_or_default();
            Ok(if r["resumed"] == true {
                let at = r["at"].as_str().unwrap_or_default();
                let place = if r["on"] == "page" {
                    "on the live page"
                } else {
                    "on the phone"
                };
                let by = r["by"].as_str().unwrap_or_default();
                format!(
                    "resumed {device}: the agent may use it again (stopped {place} at {at}; allowed by {by})"
                )
            } else {
                format!("nothing to resume: {device} was not stopped")
            })
        }
        #[cfg(feature = "android")]
        Verb::Pair | Verb::Untether => Ok(String::new()),
        Verb::Routes { app, fuzz } => {
            let r = client
                .call("routes", with(json!({"app": app, "fuzz": fuzz})))
                .await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(show_routes(&r))
        }
        Verb::Drain { app, begin, idle } => {
            let r = client
                .call(
                    "drain",
                    with(json!({"app": app, "begin": begin, "idle_s": idle})),
                )
                .await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(show_drain(&r))
        }
        Verb::Storage { app, begin } => {
            let r = client
                .call("storage", with(json!({"app": app, "begin": begin})))
                .await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(show_storage(&r))
        }
        Verb::Perf => {
            let r = client.call("perf", with(json!({}))).await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(show_perf(&r))
        }
        Verb::Daemon { .. }
        | Verb::Up { .. }
        | Verb::Down
        | Verb::Status
        | Verb::Dev { .. }
        | Verb::Doctor { .. }
        | Verb::Init { .. }
        | Verb::Start { .. }
        | Verb::Ios { .. }
        | Verb::Live { .. }
        | Verb::Mcp
        | Verb::Expose { .. }
        | Verb::Heatmap { .. }
        | Verb::Recipe { .. }
        | Verb::Skill
        | Verb::Version => Ok(String::new()),
    }
}

fn read_picture(path: &std::path::Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

const NOTHING_PINNED: &str = "nothing pinned; nothing to put back";

/// `internet` is `internet.steps` when no file has the bare name.
/// Pins the pairs of a run's `.env` file for the length of the run (decision D466). The reply is the line the replay
/// starts with.
pub(crate) async fn pin_for_a_run(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    file: &std::path::Path,
    pairs: &[(String, String)],
) -> Result<String, Failure> {
    let values: serde_json::Map<String, Value> =
        pairs.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
    let r = client
        .call(
            "env",
            with(json!({"action": "set", "values": values, "scoped": true})),
        )
        .await;
    let r = match r {
        Ok(r) => r,
        Err(f) => {
            let after = match put_back_after_a_run(client, with).await {
                Ok(line) if line.ends_with(NOTHING_PINNED) => String::new(),
                Ok(line) | Err(line) => format!("\n{line}"),
            };
            return Err(Failure::Local(format!(
                "no step ran: {} could not be pinned: {}{after}",
                file.display(),
                f.message()
            )));
        }
    };
    let pinned: Vec<String> = r["pins"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| {
            format!(
                "{}={}",
                p["key"].as_str().unwrap_or_default(),
                p["value"].as_str().unwrap_or_default()
            )
        })
        .chain(
            r["demo"]
                .as_bool()
                .filter(|d| *d)
                .map(|_| "demo=on".to_string()),
        )
        .collect();
    let left = r["left"]
        .as_str()
        .map(|l| format!("{l}\n"))
        .unwrap_or_default();
    Ok(format!(
        "{left}env {} pinned for this run, from {}",
        pinned.join(", "),
        file.display()
    ))
}

/// Puts the run's environment back. A daemon killed during the run is started again, because the record of what
/// to put back is a file (observed: `kill -9` of the daemon mid-run, decision D467).
pub(crate) async fn put_back_after_a_run(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
) -> Result<String, String> {
    let mut attempt = client.call("env", with(json!({"action": "restore"}))).await;
    for _ in 0..5 {
        let Err(f) = &attempt else { break };
        // Seen on Windows after the daemon was killed: a client that connects at once reaches its dying pipe
        // (`The pipe is being closed`), and a new daemon's agent is refused while the dead one's still holds
        // UiAutomation, for a few seconds.
        if !(f.daemon_gone() || f.message().contains("UiAutomation")) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        match Client::connect(client.session().to_string()).await {
            Ok(fresh) => {
                *client = fresh;
                attempt = client.call("env", with(json!({"action": "restore"}))).await;
            }
            Err(f) => attempt = Err(f),
        }
    }
    attempt
        .map(|r| {
            format!(
                "env {}",
                r["line"]
                    .as_str()
                    .unwrap_or_default()
                    .trim_start_matches("ok ")
            )
        })
        .map_err(|f| {
            format!(
                "env is still pinned: {}; `phonedriver env restore` tries again",
                f.message()
            )
        })
}

/// A replay's answer with the lines about its environment: before the steps what was pinned, after them what was
/// put back, and on a failure a note that adds to its message.
pub(crate) fn with_env_lines(
    played: Result<String, Failure>,
    pin: &str,
    back: Result<String, String>,
    json: bool,
) -> Result<String, Failure> {
    let after = match &back {
        Ok(line) | Err(line) => line.clone(),
    };
    match played {
        Ok(out) if json => {
            let mut v: Value =
                serde_json::from_str(&out).unwrap_or_else(|_| json!({"replay": out}));
            v["env"] = json!({"pinned": pin, "after": after, "put_back": back.is_ok()});
            Ok(v.to_string())
        }
        Ok(out) => Ok(format!("{pin}\n{out}\n{after}")),
        Err(Failure::Local(m)) => Err(Failure::Local(format!("{m}\n{after}"))),
        Err(report @ Failure::Report(_)) => Err(report),
        Err(Failure::Rpc(mut e)) => {
            e.message = format!("{}\n{after}", e.message);
            Err(Failure::Rpc(e))
        }
    }
}

/// `env`: what is pinned, `set` pins, `restore` puts back.
async fn env_verb(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    action: Option<String>,
    pairs: Vec<String>,
    from: Option<PathBuf>,
    save: Option<PathBuf>,
    json_out: bool,
) -> Result<String, Failure> {
    let local = |m: String| Failure::Local(m);
    let params = match action.as_deref() {
        None | Some("restore") if !pairs.is_empty() || from.is_some() || save.is_some() => {
            return Err(local(format!(
                "pairs, --from and --save go with `set`: phonedriver env set {}",
                pairs.first().map_or("theme=dark", String::as_str)
            )));
        }
        None => json!({}),
        Some("restore") => json!({"action": "restore"}),
        _ => {
            let mut all: Vec<(String, String)> = match &from {
                Some(file) => crate::envfile::read(file).map_err(local)?,
                None => Vec::new(),
            };
            for pair in &pairs {
                let (key, value) = phonedriver_core::env::parse(pair).map_err(local)?;
                all.retain(|(k, _)| *k != key);
                all.push((key, value));
            }
            if all.is_empty() {
                return Err(local(format!(
                    "env set needs pairs, such as {}",
                    phonedriver_core::env::WORDS
                )));
            }
            if let Some(file) = &save {
                crate::envfile::write(file, &all).map_err(local)?;
            }
            let values: serde_json::Map<String, Value> =
                all.into_iter().map(|(k, v)| (k, json!(v))).collect();
            json!({"action": "set", "values": values})
        }
    };
    let r = client.call("env", with(params)).await?;
    if json_out {
        return Ok(r.to_string());
    }
    let line = r["line"].as_str().unwrap_or_default().to_string();
    Ok(match &save {
        Some(file) if action.as_deref() == Some("set") => {
            format!(
                "{line}\nsaved {}: `replay` pins it beside the steps of the same name",
                file.display()
            )
        }
        _ => line,
    })
}

/// A replay's answer with the line about the interruptions of `--chaos`: after a good run what it survived, after a
/// failure the interruptions that came before the step that broke.
fn with_chaos_line(
    played: Result<String, Failure>,
    run: &Replay,
    json: bool,
) -> Result<String, Failure> {
    let Some(chaos) = &run.chaos else {
        return played;
    };
    let line = chaos.said();
    match played {
        Ok(out) if json => {
            let mut v: Value =
                serde_json::from_str(&out).unwrap_or_else(|_| json!({"replay": out}));
            v["chaos"] = json!(line);
            Ok(v.to_string())
        }
        Ok(out) => Ok(format!("{out}\n{line}")),
        Err(Failure::Local(m)) => Err(Failure::Local(format!("{m}\n{line}"))),
        Err(report @ Failure::Report(_)) => Err(report),
        Err(Failure::Rpc(mut e)) => {
            e.message = format!("{}\n{line}", e.message);
            Err(Failure::Rpc(e))
        }
    }
}

fn matrix_args(
    file: PathBuf,
    axes: crate::matrix::Axes,
    on: Vec<String>,
    text: bool,
    keep: Vec<String>,
    out: Option<PathBuf>,
    vars: Vec<(String, String)>,
) -> Result<crate::matrix::Args, Failure> {
    let mut checked: crate::matrix::Axes = Vec::new();
    for (key, values) in axes {
        let mut each = Vec::new();
        for v in values {
            let v = v.trim();
            each.push(if key == "size" && v == "default" {
                v.to_string()
            } else {
                phonedriver_core::env::check(key, v).map_err(Failure::Local)?
            });
        }
        checked.push((key, each));
    }
    Ok(crate::matrix::Args {
        file: steps_file(&file),
        axes: checked,
        on,
        text,
        keep,
        out,
        vars,
        personas: Vec::new(),
        layout: false,
        all: false,
    })
}

fn steps_file(file: &std::path::Path) -> PathBuf {
    if file.extension().is_none() && !file.exists() {
        file.with_extension("steps")
    } else {
        file.to_path_buf()
    }
}

/// `ghost`: a teaching that also watches for silent bugs (decision D645). Every way of ending it keeps what was seen.
async fn ghost(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    out: &std::path::Path,
    save: Option<PathBuf>,
    app: Option<String>,
    json_out: bool,
) -> Result<String, Failure> {
    writable(out)?;
    if let Some(file) = &save {
        writable(file)?;
    }
    let mut steps = Vec::new();
    if let Some(app) = &app {
        client
            .call("teach", with(json!({"check": true, "ghost": true})))
            .await?;
        steps = launched(client, with, app).await?;
    }
    let ask = json!({"ghost": true, "from": steps.len()});
    let mut r = watched(client, with, ask, "ghost", json_out).await?;
    let touched = r["steps"].as_array().cloned().unwrap_or_default();
    let save_to = save.as_ref().filter(|_| !touched.is_empty());
    let steps_path = save_to.map(|file| file.display().to_string());
    let text = crate::ghost::report(&r, steps_path.as_deref());
    let written = out
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| stage(out, text.as_bytes()));
    let saved = match &save {
        Some(file) if !touched.is_empty() => {
            steps.extend(touched);
            Some(keep_watched(client, with, file, steps, &r).await?)
        }
        Some(file) => Some(format!(
            "no touch became a step, so {} was not written",
            file.display()
        )),
        None => None,
    };
    if let Err(e) = written {
        return Err(Failure::Local(format!(
            "cannot write {}: {e}\n{}",
            out.display(),
            ghost_words(&r, "not written", saved.as_deref())
        )));
    }
    if json_out {
        let found = r["findings"].take();
        return Ok(json!({"path": out, "steps": steps_path, "findings": found}).to_string());
    }
    Ok(ghost_words(
        &r,
        &out.display().to_string(),
        saved.as_deref(),
    ))
}

/// Refuses a file that cannot be written before anything is watched, so that a session is not lost at its end.
fn writable(file: &std::path::Path) -> Result<(), Failure> {
    let dir = file
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    let tried = if file.is_dir() {
        Err(std::io::Error::other("it is a folder"))
    } else {
        std::fs::create_dir_all(dir).and_then(|()| tempfile::tempfile_in(dir).map(drop))
    };
    tried.map_err(|e| Failure::Local(format!("cannot write {}: {e}", file.display())))
}

/// Saves a watch's steps as `teach` does. A watch is long and the landmark needs the device once more, so when that
/// read fails the steps are saved without it rather than lost.
async fn keep_watched(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    file: &std::path::Path,
    mut steps: Vec<Value>,
    r: &Value,
) -> Result<String, Failure> {
    match save_taught(client, with, file, steps.clone(), r, false).await {
        Ok(said) => Ok(said),
        Err(why) => {
            name_secrets(&mut steps);
            if let Some(dir) = file.parent().filter(|d| !d.as_os_str().is_empty()) {
                let _ = std::fs::create_dir_all(dir);
            }
            store_steps(file, &steps)
                .map_err(|e| Failure::Local(format!("cannot write {}: {e}", file.display())))?;
            Ok(format!(
                "saved {} ({}) without the line that checks where it ends: {}",
                file.display(),
                plural(steps.len() as u64, "step"),
                why.message()
            ))
        }
    }
}

/// `ghost`'s reply: a summary line, a line a finding, then what became of the steps.
fn ghost_words(r: &Value, out: &str, saved: Option<&str>) -> String {
    let found = r["findings"].as_array().map_or(&[][..], Vec::as_slice);
    let mut said = format!(
        "ok watched {} s · {} · {} · {out}",
        r["watched_ms"].as_u64().unwrap_or(0) / 1000,
        plural(
            r["steps"].as_array().map_or(0, Vec::len) as u64,
            "touched step"
        ),
        plural(found.len() as u64, "finding"),
    );
    if let Some(why) = r["ended"].as_str() {
        said.push_str(&format!(" · ended by itself: {why}"));
    }
    for f in found {
        said.push_str(&format!("\n  ! {}", f["line"].as_str().unwrap_or_default()));
    }
    for gap in r["missing"].as_array().into_iter().flatten() {
        said.push_str(&format!(
            "\nnot watched: {}",
            gap.as_str().unwrap_or_default()
        ));
    }
    if let Some(saved) = saved {
        said.push('\n');
        said.push_str(saved.strip_prefix("ok ").unwrap_or(saved));
    }
    said
}

/// `teach`: watches the device until Enter, `teach --stop` or the live page ends it, printing each step as the
/// daemon reads it, then saves the steps as `save` would, ending with the landmark of the screen it ended on.
/// What `teach --stop` says. The shell that began the teaching saves the file and counts more than the touches: the
/// launch `--app` adds, and the landing check.
fn stopped_words(taught: u64) -> String {
    format!(
        "ok stopped the teaching · {} taught; the shell that began it saves them, and counts the app's launch and the landing check as steps too",
        plural(taught, "step")
    )
}

async fn teach(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    file: PathBuf,
    app: Option<String>,
    json_out: bool,
) -> Result<String, Failure> {
    writable(&file)?;
    let mut steps = Vec::new();
    if let Some(app) = &app {
        client.call("teach", with(json!({"check": true}))).await?;
        steps = launched(client, with, app).await?;
    }
    let r = watched(client, with, json!({}), "teach", json_out).await?;
    steps.extend(r["steps"].as_array().cloned().unwrap_or_default());
    save_taught(client, with, &file, steps, &r, json_out).await
}

/// Opens `app` on its first screen and answers the step that did, for a flow to start with.
async fn launched(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    app: &str,
) -> Result<Vec<Value>, Failure> {
    client.call("journal", with(json!({}))).await?;
    client
        .call(
            "act",
            with(json!({"action": {"kind": "launch", "app": app, "restart": true}})),
        )
        .await?;
    let r = client.call("journal", with(json!({}))).await?;
    Ok(r["steps"].as_array().cloned().unwrap_or_default())
}

/// Makes the `teach` call `ask` describes and prints its lines until Enter, Ctrl-C, another shell's `--stop` or the
/// live page ends it. Ctrl-C throws a teaching away and ends a watch (`verb` is `ghost`) as Enter does.
async fn watched(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    ask: Value,
    verb: &str,
    json_out: bool,
) -> Result<Value, Failure> {
    use std::io::{IsTerminal, Write};
    let mut watcher = Client::connect_as(client.session().to_string(), "teach").await?;
    let by_terminal = std::io::stdin().is_terminal();
    let (enter_tx, mut enter) = tokio::sync::mpsc::unbounded_channel::<()>();
    if by_terminal {
        std::thread::spawn(move || {
            let mut line = String::new();
            if std::io::stdin().read_line(&mut line).is_ok_and(|n| n > 0) {
                let _ = enter_tx.send(());
            }
        });
    }
    let ends = if by_terminal {
        "do it on the phone, then press Enter here".to_string()
    } else {
        format!("do it on the phone; `phonedriver {verb} --stop` ends it")
    };
    let print = |line: &str| {
        let mut out: Box<dyn Write> = if json_out {
            Box::new(std::io::stderr().lock())
        } else {
            Box::new(std::io::stdout().lock())
        };
        let _ = if line.starts_with("watching ") {
            writeln!(out, "{line} · {ends}")
        } else {
            writeln!(out, "{line}")
        };
        let _ = out.flush();
    };
    let discards = verb == "teach";
    let call = watcher.call_with("teach", with(ask), print);
    tokio::pin!(call);
    let mut stopping = false;
    loop {
        tokio::select! {
            r = &mut call => return r,
            Some(()) = enter.recv(), if !stopping => {
                stopping = true;
                client.call("teach", with(json!({"stop": true, "ghost": !discards}))).await?;
            }
            Ok(()) = tokio::signal::ctrl_c(), if !stopping => {
                stopping = true;
                client.call("teach", with(json!({"stop": true, "discard": discards, "ghost": !discards}))).await?;
            }
        }
    }
}

/// Writes what `teach` answered as `save` would: the secrets named, the landmark of the screen it ended on last.
/// Shared by the command line and the live page's teach button.
pub(crate) async fn save_taught(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    file: &std::path::Path,
    mut steps: Vec<Value>,
    r: &Value,
    json_out: bool,
) -> Result<String, Failure> {
    let file = file.to_path_buf();
    let unmapped = r["unmapped"].as_u64().unwrap_or(0);
    let left = if unmapped > 0 {
        format!(" · {} not saved", plural(unmapped, "touch"))
    } else {
        String::new()
    };
    let ended = r["ended"]
        .as_str()
        .map(|why| format!(" · ended by itself: {why}"))
        .unwrap_or_default();
    if steps.is_empty() {
        return Err(Failure::Local(format!(
            "nothing was taught: no touch became a step{left}{ended} ({} was not written)",
            file.display()
        )));
    }
    name_secrets(&mut steps);
    let done = steps.len();
    let before = r["before"].as_array().map(Vec::as_slice);
    let landmark = match paths::named(&file) {
        Some((app, _)) => Some(arrival(client, with, &file, &app, &steps, before).await?),
        None => {
            let screen = client
                .call("snapshot", with(json!({"elements": true})))
                .await?;
            paths::landmark_after(
                screen["elements"].as_array().map_or(&[][..], Vec::as_slice),
                before,
            )
        }
    };
    let lands = landmark.as_ref().and_then(paths::lands_on).map_or_else(
        || ", no text on the last screen to land on".to_string(),
        |text| format!(", lands on {text}"),
    );
    steps.extend(landmark);
    if let Some(dir) = file.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)
            .map_err(|e| Failure::Local(format!("cannot write {}: {e}", file.display())))?;
    }
    store_steps(&file, &steps)
        .map_err(|e| Failure::Local(format!("cannot write {}: {e}", file.display())))?;
    if json_out {
        return Ok(json!({"path": file, "steps": done, "unmapped": unmapped}).to_string());
    }
    Ok(format!(
        "ok saved {} ({}{lands}){left}{ended}",
        file.display(),
        plural(done as u64, "step")
    ))
}

/// Writes steps as `save` does, one JSON object a line.
pub(crate) fn store_steps(file: &std::path::Path, steps: &[Value]) -> std::io::Result<()> {
    let text: String = steps.iter().map(|s| format!("{s}\n")).collect();
    stage(file, text.as_bytes())
}

/// Writes `bytes` to `file` through a new file of a random name beside it, so a crash leaves the old file whole and no
/// path that someone else put beside it (a link, a file of theirs) is followed or replaced (decision D105).
fn stage(file: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let dir = file
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    let mut staged = tempfile::Builder::new()
        .prefix(".phonedriver-")
        .suffix(".steps")
        .tempfile_in(dir)?;
    staged.write_all(bytes)?;
    staged.persist(file).map(drop).map_err(|e| e.error)
}

/// The reply to `screenshot --unlabeled`: how many controls, the strip's size and file, then their refs in the
/// strip's order. With none there is no file.
fn unlabeled_reply(
    refs: &[phonedriver_core::element::Ref],
    shot: &ScreenshotResult,
    path: &str,
) -> String {
    if refs.is_empty() {
        return format!("ok {NO_UNLABELED}");
    }
    let list: Vec<String> = refs.iter().map(ToString::to_string).collect();
    format!(
        "ok {} · {}x{} px · {path}\n{}",
        plural(refs.len() as u64, "unlabeled control"),
        shot.width,
        shot.height,
        list.join(" ")
    )
}

pub(crate) const NO_UNLABELED: &str = "no unlabeled controls on this screen";

/// The reply to `screenshot --unexplained`: how many parts, then each part's top left in screen points, its size and
/// (with `files`) its file, and how a pixel of a part becomes a point to tap. With none there is no file.
pub(crate) fn unexplained_reply(parts: &[crate::wire::Part], files: bool) -> String {
    let Some(first) = parts.first() else {
        return format!("ok {NO_UNEXPLAINED}");
    };
    let mut out = format!(
        "ok {} the snapshot has no text for",
        plural(parts.len() as u64, "part")
    );
    for p in parts {
        out.push_str(&format!(
            "\nat {},{} · {}x{} px",
            p.origin.x, p.origin.y, p.width, p.height
        ));
        if files {
            out.push_str(" · ");
            out.push_str(&p.path);
        }
    }
    let (px, py) = (first.width / 2, first.height / 2);
    out.push_str(&format!(
        "\nhint: a pixel is its part's top left plus the pixel: {px},{py} in the first is `tap {},{}`",
        first.origin.x + px as f32,
        first.origin.y + py as f32
    ));
    out
}

pub(crate) const NO_UNEXPLAINED: &str =
    "the snapshot has text for all of this screen, so no picture was taken";

/// `text` with every secret the daemon remembers masked: for text this process made from what the screen shows, such
/// as the words a comparison read from a screenshot (decision D105).
pub(crate) async fn masked(client: &mut Client, text: &str) -> Result<String, Failure> {
    let reply = client.call("mask", json!({"text": text})).await?;
    Ok(reply["text"].as_str().unwrap_or_default().to_string())
}

/// The report on two screenshots, and with `image` the later one written with its changed regions boxed.
pub(crate) fn compared(
    before: &[u8],
    after: &[u8],
    image: Option<&std::path::Path>,
) -> Result<String, String> {
    let report = crate::compare::compare(before, after, 0.0)?;
    let mut text = crate::compare::render(&report);
    if let Some(path) = image.filter(|_| !report.regions.is_empty()) {
        let marks: Vec<phonedriver_video::marks::Mark> = report
            .regions
            .iter()
            .enumerate()
            .map(|(i, r)| phonedriver_video::marks::Mark {
                label: (i + 1).to_string(),
                x: r.x,
                y: r.y,
                w: r.w,
                h: r.h,
            })
            .collect();
        let boxed = phonedriver_video::marks::draw_marks(after, &marks)?;
        std::fs::write(path, boxed).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        text.push_str(&format!("\n{}", path.display()));
    }
    Ok(text)
}

/// Says on a terminal how long a person has had, in one line that is rewritten each second, until `work` is done.
async fn counting<T>(what: &str, total_ms: u64, work: impl std::future::Future<Output = T>) -> T {
    let clock = |ms: u64| format!("{}:{:02}", ms / 60_000, ms / 1000 % 60);
    let what: String = what.chars().filter(|c| !c.is_control()).collect();
    let started = std::time::Instant::now();
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
    tokio::pin!(work);
    loop {
        tokio::select! {
            out = &mut work => {
                eprint!("\r\x1b[2K");
                return out;
            }
            _ = tick.tick() => eprint!(
                "\r\x1b[2K… waiting for a person: {what} ({} of {})",
                clock(started.elapsed().as_millis() as u64),
                clock(total_ms)
            ),
        }
    }
}

fn wait_asked(condition: &str, app: Option<&str>, until: Option<&str>) -> Result<Value, Failure> {
    if let Some(what) = condition.strip_prefix("human:") {
        let what = what.trim();
        if what.is_empty() {
            return Err(Failure::Local(
                "`human:` needs what the person is to do, as in `human:\"sign in\"`; nothing was waited for"
                    .into(),
            ));
        }
        let mut human = json!({"what": what});
        if let Some(until) = until {
            human["until"] = match until.strip_prefix("gone:") {
                Some(rest) => json!({"gone": parse_target(rest)}),
                None => json!({"appears": parse_target(until)}),
            };
        }
        return Ok(json!({"human": human}));
    }
    if until.is_some() {
        return Err(Failure::Local(
            "`--until` goes with `human:`: it says what ends the person's turn; nothing was waited for"
                .into(),
        ));
    }
    Ok(wait_condition(condition, app))
}

fn wait_condition(condition: &str, app: Option<&str>) -> Value {
    if let Some(state) = condition.strip_prefix("vpn:") {
        return json!({"vpn": state});
    }
    if let Some(pattern) = condition.strip_prefix("log:") {
        return json!({"log": {"pattern": pattern, "app": app}});
    }
    if let Some(pattern) = condition.strip_prefix("notification:") {
        return json!({"notification": {"pattern": pattern, "app": app}});
    }
    if let Some(text) = condition.strip_prefix("request:") {
        return json!({"request": text.trim_matches('"')});
    }
    match condition.strip_prefix("gone:") {
        Some(rest) => json!({"gone": parse_target(rest)}),
        None if condition == "settled" => json!({"settled": true}),
        None => json!({"appears": parse_target(condition)}),
    }
}

/// The wire form of a verb that acts on the screen: an `act` action, or `{"kind": "wait", ...}` for `wait`, which a
/// batch carries as a step. `secret` is the text of a `type --secret`.
pub(crate) fn step_json(verb: &Verb, secret: Option<&str>) -> Result<Value, Failure> {
    Ok(match verb {
        Verb::Tap {
            target,
            role,
            count,
            long,
            select,
            ..
        } => {
            let mut t = parse_target(target);
            if let Some(role) = role {
                t["role"] = role_json(role)?;
            }
            let mut a = json!({"kind": "tap", "target": t});
            if let Some(c) = count {
                a["count"] = json!(c);
            }
            if let Some(l) = long {
                a["long"] = json!(l);
            }
            if let Some(value) = select {
                a["select"] = json!(value);
            }
            a
        }
        Verb::Gesture { spec, .. } => {
            let mut a: Value = serde_json::from_str(spec)
                .map_err(|e| Failure::Local(format!("the gesture is not JSON: {e}")))?;
            a["kind"] = json!("gesture");
            a
        }
        Verb::Swipe {
            direction,
            from,
            distance,
            fast,
            ..
        } => {
            let mut a = json!({"kind": "swipe", "direction": direction, "fast": fast});
            if let Some(f) = from {
                a["from"] = parse_target(f);
            }
            if let Some(d) = distance {
                a["distance"] = json!(d);
            }
            a
        }
        Verb::Scroll {
            direction,
            within,
            until,
            max,
            collect,
            ..
        } => {
            let mut a = json!({"kind": "scroll", "direction": direction});
            if let Some(limit) = collect {
                a["collect"] = json!(limit);
            }
            if let Some(w) = within {
                a["in"] = parse_target(w);
            }
            if let Some(u) = until {
                a["until"] = parse_target(u);
            }
            if let Some(m) = max {
                a["max"] = json!(m);
            }
            a
        }
        Verb::Drag { from, to, .. } => {
            json!({"kind": "drag", "from": parse_target(from), "to": parse_target(to)})
        }
        Verb::Pinch {
            direction,
            at,
            distance,
            ..
        } => {
            let mut a = json!({"kind": "pinch", "direction": direction});
            if let Some(t) = at {
                a["at"] = parse_target(t);
            }
            if let Some(d) = distance {
                a["distance"] = json!(d);
            }
            a
        }
        Verb::Launch {
            app,
            grant,
            restart,
            jump,
            source,
            ..
        } => {
            let mut a = json!({"kind": "launch", "app": app, "grant": grant, "restart": restart});
            if let Some(name) = jump {
                a["jump"] = json!(name);
            }
            if *source {
                a["source"] = json!(true);
            }
            a
        }
        Verb::Open { url, app } => json!({"kind": "open", "url": url, "app": app}),
        Verb::Type {
            text,
            into,
            mode,
            submit,
            append,
            secret: is_secret,
            ..
        } => {
            let text = secret.or(text.as_deref()).unwrap_or_default();
            let mut a = json!({"kind": "type", "text": text, "secret": is_secret, "submit": submit, "append": append});
            if let Some(i) = into {
                a["into"] = parse_target(i);
            }
            if let Some(m) = mode {
                a["mode"] = json!(m);
            }
            a
        }
        Verb::Set {
            fields,
            secret: named,
            ..
        } => {
            let mut all = Vec::new();
            for pair in fields {
                let (field, value) = pair.split_once('=').ok_or_else(|| {
                    Failure::Local(format!(
                        "`{pair}` is not `field=value`: name the field, then `=`, then the value\nexample: phonedriver set \"Name=Ada Lovelace\" \"Dark theme=on\""
                    ))
                })?;
                all.push(json!({"field": set_target(field)?, "value": value}));
            }
            if let Some(field) = named {
                all.push(json!({"field": set_target(field)?, "value": secret.unwrap_or_default(), "secret": true}));
            }
            json!({"kind": "set", "fields": all})
        }
        Verb::Clear { target, .. } => json!({"kind": "clear", "target": parse_target(target)}),
        Verb::Press { key, .. } => json!({"kind": "press", "key": key}),
        Verb::Back => json!({"kind": "press", "key": "back"}),
        Verb::Home => json!({"kind": "press", "key": "home"}),
        Verb::Wait {
            condition,
            app,
            until,
        } => {
            json!({"kind": "wait", "condition": wait_asked(condition, app.as_deref(), until.as_deref())?})
        }
        Verb::Check { .. } => {
            let mut step = check_json(verb);
            step["kind"] = json!("check");
            step
        }
        _ => {
            return Err(Failure::Local(
                "that command cannot be a step of a batch".into(),
            ));
        }
    })
}

/// The params of a `check`: its target, and `equals` and `as` when given.
fn check_json(verb: &Verb) -> Value {
    let Verb::Check {
        target,
        equals,
        name,
    } = verb
    else {
        return Value::Null;
    };
    let mut p = json!({"target": parse_target(target)});
    if let Some(e) = equals {
        p["equals"] = json!(e);
    }
    if let Some(n) = name {
        p["as"] = json!(n);
    }
    p
}

/// Splits a command line into words: spaces separate them, single or double quotes keep spaces in one, a backslash
/// quotes the next character outside single quotes.
fn split_words(line: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') | (None, '\\') => {
                cur.push(chars.next().ok_or("the line ends with a backslash")?);
            }
            (Some(_), c) => cur.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                started = true;
            }
            (None, c) if c.is_whitespace() => {
                if started || !cur.is_empty() {
                    words.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if quote.is_some() {
        return Err("a quote is not closed".into());
    }
    if started || !cur.is_empty() {
        words.push(cur);
    }
    Ok(words)
}

/// One step of `phonedriver batch`, written as the command line it would be on its own.
fn parse_step_line(line: &str) -> Result<Value, String> {
    use clap::{CommandFactory, FromArgMatches};
    let words = split_words(line)?;
    let first_line = |e: clap::Error| e.to_string().lines().next().unwrap_or_default().to_string();
    let matches = Cli::command()
        .try_get_matches_from(std::iter::once("phonedriver".to_string()).chain(words))
        .map_err(first_line)?;
    let typed = |a: &clap::Arg| {
        matches.value_source(a.get_id().as_str()) == Some(clap::parser::ValueSource::CommandLine)
    };
    let cli = Cli::from_arg_matches(&matches).map_err(first_line)?;
    let verb = cli.command.ok_or("the step is empty")?;
    let waits = matches!(&verb, Verb::Wait { .. });
    // Issue #50: a step took the batch's options, ran without them and answered ok, so `press home --device` with
    // another device's id pressed home on the batch's device.
    if let Some(flag) = Cli::command()
        .get_arguments()
        .filter(|a| a.is_global_set() && typed(a))
        .find_map(|a| a.get_long().filter(|l| !(waits && *l == "timeout")))
    {
        return Err(format!(
            "`--{flag}` goes on the batch, not on a step{}",
            if flag == "timeout" {
                "; only a `wait` step takes its own"
            } else {
                ""
            }
        ));
    }
    if matches!(&verb, Verb::Type { secret: true, .. }) {
        return Err("secret text cannot go in a batch; run `type --secret` on its own".into());
    }
    if matches!(
        &verb,
        Verb::Set {
            secret: Some(_),
            ..
        }
    ) {
        return Err("secret text cannot go in a batch; run `set --secret` on its own".into());
    }
    let mut step = step_json(&verb, None).map_err(|f| f.message())?;
    if let Some(ms) = cli.timeout.filter(|_| waits) {
        step["timeout_ms"] = json!(ms);
    }
    Ok(step)
}

/// Sends the steps as one `batch` call and prints the numbered steps and the one diff, or fails naming the step.
pub(crate) async fn run_batch(
    client: &mut Client,
    steps: Vec<Value>,
    g: &Globals,
    earlier: &Earlier,
) -> Result<String, Failure> {
    let sent = steps.len();
    let mut p = json!({"steps": steps});
    if guard_off(guard_env().as_deref()) {
        p["approval"] = json!(Approval::Autonomous);
    } else if let Some(a) = g.approval {
        p["approval"] = json!(a);
    }
    if let Some(shown) = &g.approved {
        p["approved"] = json!(shown);
    }
    if !g.ask.is_empty() {
        p["ask"] = json!(g.ask);
    }
    if let Some(d) = &g.device {
        p["device"] = json!(d);
    }
    if g.share {
        p["share"] = json!(true);
    }
    put_display(&mut p, g.display);
    if let Some(t) = g.timeout {
        p["timeout_ms"] = json!(t);
    }
    if let Some(t) = g.expect_change {
        p["expect_change_ms"] = json!(t);
    }
    if !g.expect.is_empty() {
        p["expect"] = json!(g.expect);
    }
    let r = client.call("batch", p).await?;
    show_batch(&r, g.json, sent, earlier)
}

/// The steps a call ran before the ones now sent: a batch goes on from the step the guard held, and its reply counts
/// and lists the steps as the call gave them (decision D567).
#[derive(Debug, Default, Clone)]
pub(crate) struct Earlier {
    pub steps: usize,
    pub lines: Vec<String>,
}

fn show_batch(
    result: &Value,
    json: bool,
    sent: usize,
    earlier: &Earlier,
) -> Result<String, Failure> {
    let r: BatchResult = decode(result)?;
    let total = earlier.steps + result["steps"].as_array().map_or(0, Vec::len);
    let alone = sent == 1 && earlier.steps == 0;
    let mut lines = net_lines(result);
    lines.extend(perf_lines(result));
    let said_before = lines.len();
    lines.extend(earlier.lines.iter().cloned());
    let simulator = r
        .observation
        .header
        .device
        .as_ref()
        .is_some_and(|d| d.id.starts_with("sim:"));
    for (i, s) in r.steps.iter().enumerate() {
        // A step's own "not responding" ends its summary, so only an earlier one needs lines of its own.
        let fault = s
            .crashed
            .as_ref()
            .filter(|c| !c.not_responding || c.earlier)
            .map(|c| fault_lines(c, simulator));
        if alone && !s.fields.is_empty() {
            lines.extend(s.fields.iter().map(FieldResult::line));
            lines.extend(fault.iter().flat_map(|f| f.lines().map(str::to_string)));
            continue;
        }
        let verified = match (&s.verified, &s.unverified) {
            (Some(true), _) => " · verified".to_string(),
            (Some(false), Some(u)) => format!(" · NOT verified: {}", u.shows),
            (Some(false), None) => " · NOT verified".to_string(),
            _ => String::new(),
        };
        lines.push(format!(
            "{}. {}{verified}",
            earlier.steps + i + 1,
            s.summary
        ));
        lines.extend(s.rows.iter().map(|row| format!("   {row}")));
        lines.extend(s.fields.iter().map(|f| format!("   {}", f.line())));
        if let Some(u) = &s.unverified {
            lines.push(format!("   hint: {}", u.hint));
        }
        lines.extend(
            fault
                .iter()
                .flat_map(|f| f.lines().map(|l| format!("   {l}"))),
        );
    }
    if let Some(f) = &r.failed {
        let code = f.error["code"].as_i64().unwrap_or(-32603) as i32;
        let message = f.error["message"].as_str().unwrap_or_default();
        let mut text = match &f.set {
            Some(set) => {
                let at = set.done.len() + 1;
                let of = at + set.not_tried.len();
                let stopped = format!(
                    "set stopped at field {at} of {of}, {}: {message}",
                    set.field
                );
                if alone {
                    stopped
                } else {
                    format!(
                        "step {} of {} failed: {stopped}",
                        earlier.steps + f.step,
                        earlier.steps + sent
                    )
                }
            }
            None => format!(
                "step {} of {} failed: {message}",
                earlier.steps + f.step,
                earlier.steps + sent
            ),
        };
        for l in &lines {
            text.push('\n');
            text.push_str(l);
        }
        if let Some(set) = &f.set {
            let indent = if alone { "" } else { "   " };
            for field in &set.done {
                text.push_str(&format!("\n{indent}{}", field.line()));
            }
            if !set.not_tried.is_empty() {
                text.push_str(&format!(
                    "\n{indent}not tried: {}",
                    set.not_tried.join(", ")
                ));
            }
        }
        if !r.observation.text.is_empty() {
            text.push_str("\nscreen now, against what you last saw:\n");
            text.push_str(&r.observation.text);
        }
        let mut data = f.error["data"].clone();
        if let Some(o) = data.as_object_mut() {
            o.insert("step".into(), json!(f.step));
            o.insert("done".into(), json!(lines[said_before..]));
            if let Some(set) = &f.set {
                let fields: Vec<String> = set.done.iter().map(FieldResult::line).collect();
                o.insert("done_fields".into(), json!(fields));
            }
        }
        return Err(Failure::Rpc(crate::daemon::rpc::RpcError::new(
            code, text, data,
        )));
    }
    if json {
        return Ok(result.to_string());
    }
    let mut head = match r.steps.as_slice() {
        [only] if alone && !only.fields.is_empty() => format!("ok {}", only.summary),
        _ => format!("ok {}", plural(total as u64, "step")),
    };
    // A check, an assert and most waits only read the screen: there was nothing to settle and nothing to have changed.
    let acted = r.settled || r.settle_ms > 0;
    if acted && !r.settled {
        head.push_str(&format!(" · not settled after {}ms", r.settle_ms));
    } else if acted && !r.changed {
        head.push_str(&format!(" · no change after {}ms", r.settle_ms));
    } else if r.observation.kind == Kind::Full {
        head.push_str(" · new screen");
    } else if acted
        && r.observation.text.is_empty()
        && !r.steps.iter().any(|s| s.fields.iter().any(|f| !f.already))
    {
        head.push_str(" · no element changed");
    }
    head.push_str(&animating_words(&r.animating));
    let mut out = vec![head];
    out.extend(lines);
    if !r.observation.text.is_empty() {
        out.push(r.observation.text);
    }
    Ok(out.join("\n"))
}

fn role_json(word: &str) -> Result<Value, Failure> {
    phonedriver_core::element::Role::from_word(word)
        .and_then(|r| serde_json::to_value(r).ok())
        .ok_or_else(|| Failure::Local(format!("unknown role {word:?}; use a word from a snapshot line such as button, cell, textbox or switch")))
}

pub(crate) fn decode<T: serde::de::DeserializeOwned>(v: &Value) -> Result<T, Failure> {
    serde_json::from_value(v.clone())
        .map_err(|e| Failure::Local(format!("the daemon sent an unexpected reply: {e}")))
}

/// Every name `--device` finds a listed phone by: its id and the connections it also has or is driven over.
fn listed_names(devices: &Value) -> Vec<String> {
    let mut names = Vec::new();
    for d in devices.as_array().into_iter().flatten() {
        names.extend(d["id"].as_str().map(str::to_string));
        let ways = d["also"]
            .as_array()
            .into_iter()
            .flatten()
            .chain([&d["over"]]);
        names.extend(
            ways.filter_map(Value::as_str)
                .map(|w| format!("android:{w}")),
        );
    }
    names
}

fn with_default_device(
    table: String,
    default: Option<&str>,
    listed: &[&str],
) -> Result<String, Failure> {
    let here = |id: &str| {
        listed
            .iter()
            .any(|l| *l == id || l.split_once(':').is_some_and(|(_, bare)| bare == id))
    };
    match default {
        Some(id) if here(id) => Ok(format!(
            "{table}\ndefault device: {id} (used when `device` is omitted)"
        )),
        Some(id) => Err(Failure::Rpc(crate::daemon::rpc::RpcError::new(
            -32001,
            format!("device {id} is not connected"),
            json!({"code_name": "no_device",
                   "hint": "`phonedriver devices` with no `--device` lists what is connected."}),
        ))),
        None => Ok(table),
    }
}

const NO_DEVICES: &str = "no devices\nhint: Connect a device or start an emulator; `phonedriver doctor` says what is missing.";

fn off_devices(boot: &Value) -> Vec<phonedriver_core::error::DeviceSummary> {
    serde_json::from_value(boot["off"].clone()).unwrap_or_default()
}

/// What `devices` prints with nothing connected, given the `boot` reply that lists what is off.
fn no_devices(boot: &Value) -> String {
    match off_devices(boot).as_slice() {
        [] => NO_DEVICES.into(),
        off => format!(
            "no devices\ncan be started: {}\nhint: Start one with `phonedriver boot <name>`.",
            phonedriver_core::error::can_be_started(off)
        ),
    }
}

fn show_checkpoints(result: &Value) -> String {
    let rows: Vec<Vec<String>> = result["checkpoints"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| {
            let text = |key: &str| c[key].as_str().unwrap_or_default().to_string();
            vec![text("name"), text("app"), text("saved"), text("size")]
        })
        .collect();
    if rows.is_empty() {
        return "no checkpoints".into();
    }
    table(&rows)
}

fn show_fork(method: &str, result: &Value) -> String {
    let rows = |forks: &Value| {
        forks
            .as_array()
            .into_iter()
            .flatten()
            .map(|f| {
                let text = |key: &str| f[key].as_str().unwrap_or_default().to_string();
                vec![
                    text("id"),
                    text("model"),
                    f["of"]
                        .as_str()
                        .map(|of| format!("of {of}"))
                        .unwrap_or_default(),
                    text("state"),
                    f["leased_by"]
                        .as_str()
                        .map(|by| format!("held by {by}"))
                        .unwrap_or_default(),
                ]
            })
            .collect::<Vec<_>>()
    };
    match method {
        "fork_list" => match rows(&result["forks"]) {
            list if list.is_empty() => "no forks".into(),
            list => table(&list),
        },
        "fork_rm" => {
            let removed: Vec<&str> = result["removed"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            match removed.as_slice() {
                [] => "ok no forks to remove".into(),
                [one] => format!("ok removed {one}"),
                many => format!("ok removed {} forks\n{}", many.len(), many.join("\n")),
            }
        }
        _ => {
            let forks = rows(&result["forks"]);
            let secs = result["ms"].as_u64().unwrap_or(0) as f64 / 1000.0;
            let count = forks.len();
            let mut out = format!(
                "ok forked {} into {count} · {secs:.1} s",
                result["of_model"].as_str().unwrap_or_default(),
            );
            for row in forks {
                out.push_str(&format!("\n{}  booted", row[..2].join("  ")));
            }
            out
        }
    }
}

fn show_boot(result: &Value) -> String {
    if let Some(id) = result["id"].as_str() {
        let word = match result["already"].as_bool() {
            Some(true) => "already on:",
            _ => "booted",
        };
        return format!(
            "{word} {id} · {} · {}",
            result["model"].as_str().unwrap_or_default(),
            result["os"].as_str().unwrap_or_default()
        );
    }
    let off = off_devices(result);
    if off.is_empty() {
        return "nothing to start\nhint: `boot` starts iOS simulators and Android virtual devices that are off. Create one in Xcode or Android Studio.".into();
    }
    let mut rows = vec![vec!["ID".to_string(), "MODEL".into(), "OS".into()]];
    rows.extend(off.into_iter().map(|d| vec![d.id, d.model, d.os]));
    table(&rows)
}

fn device_table(result: &Value, saved: Option<&str>) -> String {
    let Ok(devices) = serde_json::from_value::<Vec<DeviceEntry>>(result.clone()) else {
        return result.to_string();
    };
    if devices.is_empty() {
        return NO_DEVICES.into();
    }
    let any_hidden = devices.iter().any(|d| d.hidden_display.is_some());
    let gone = saved.filter(|id| !devices.iter().any(|d| d.id == *id));
    let by_hand = devices.iter().any(|d| crate::daemon::stop::by_hand(&d.id));
    let mut head = vec!["ID", "MODEL", "OS", "TIER", "LEASE"];
    if any_hidden {
        head.push("DISPLAY");
    }
    let mut rows = vec![head.into_iter().map(String::from).collect::<Vec<_>>()];
    let mut silent = Vec::new();
    for d in devices {
        if let Some(way) = &d.over {
            silent.push(format!("{} is driven over {way}", d.id));
        } else if !d.also.is_empty() {
            silent.push(format!(
                "{} is also connected as {}",
                d.id,
                d.also.join(", ")
            ));
        }
        if let Some(why) = &d.not_answering {
            silent.push(format!("{} is not answering: {why}", d.id));
        }
        let mut row = vec![
            match saved {
                Some(id) if d.id == id => format!("{id} (default)"),
                _ => d.id,
            },
            d.model,
            match (d.os.is_empty(), &d.not_answering) {
                (true, Some(_)) => "not answering".into(),
                (true, None) => "-".into(),
                (false, _) => d.os,
            },
            d.tier,
            match (&d.stopped, d.leased_by, d.lease_idle_s) {
                (Some(s), _, _) => match s.on {
                    phonedriver_core::error::StoppedOn::Phone => {
                        format!("stopped on the phone at {}", s.at)
                    }
                    phonedriver_core::error::StoppedOn::Page => {
                        format!("stopped on the live page at {}", s.at)
                    }
                },
                (None, Some(by), Some(idle)) => format!("{by} (idle {})", span(idle)),
                (None, Some(by), None) => by,
                (None, None, _) => "-".into(),
            },
        ];
        if any_hidden {
            let on = match d.hidden_display {
                Some(id) => format!("hidden (display {id})"),
                None => "main".into(),
            };
            row.push(match d.profile {
                Some(user) => format!("{on}, user {user}"),
                None => on,
            });
        }
        rows.push(row);
    }
    if let Some(id) = gone {
        silent.push(format!("saved default {id} is not connected"));
    }
    let mut shown = table(&rows);
    for line in silent {
        shown.push('\n');
        shown.push_str(&line);
    }
    if by_hand {
        format!("{shown}\n{}", crate::daemon::stop::ON_THE_PHONE)
    } else {
        shown
    }
}

fn table(rows: &[Vec<String>]) -> String {
    let columns = rows[0].len();
    let widths: Vec<usize> = (0..columns)
        .map(|c| rows.iter().map(|r| r[c].chars().count()).max().unwrap_or(0))
        .collect();
    rows.iter()
        .map(|r| {
            r.iter()
                .zip(&widths)
                .map(|(cell, w)| format!("{cell:<w$}"))
                .collect::<Vec<_>>()
                .join("  ")
                .trim_end()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn show_shell(result: &Value, json: bool) -> Result<String, Failure> {
    if json {
        return Ok(result.to_string());
    }
    let r: ShellResult = decode(result)?;
    let mut out = if r.timed_out {
        format!("exit {} · timed out after {}ms", r.exit, r.ms)
    } else {
        format!("exit {} · {}ms", r.exit, r.ms)
    };
    if !r.output.is_empty() {
        out.push('\n');
        out.push_str(&r.output);
    }
    if let Some(action) = &r.action {
        let seen = show_action(&serde_json::to_value(action).unwrap_or_default(), false)?;
        let seen = seen.strip_prefix("ok ").unwrap_or(&seen);
        let seen = seen
            .strip_prefix("ran")
            .unwrap_or(seen)
            .trim_start_matches(" · ");
        let seen: Vec<&str> = seen
            .lines()
            .filter(|l| !l.starts_with("hint: nothing changed;"))
            .collect();
        out.push_str("\nscreen: ");
        out.push_str(&seen.join("\n"));
    }
    Ok(out)
}

/// The last line of a reply whose screen gives nothing to act on. The MCP server attaches the picture in its place.
pub(crate) const EMPTY_SCREEN: &str = "hint: this screen gives no element list; `phonedriver screenshot` shows it, and `tap x,y` taps a point on the picture";

/// Observed in the replay evaluation (`docs/bench/replay.md`): files-new-folder saved two launches that had not worked
/// and two shell commands the agent used to look around, the reply said only "saved 8 steps", and all eight ran again
/// in every replay.
const SAVED_STEP_CHARS: usize = 60;

/// `--var name=value`.
fn parse_var(text: &str) -> Result<(String, String), String> {
    match text.split_once('=') {
        Some((name, value)) if variables::is_name(name) => Ok((name.into(), value.into())),
        _ => Err("expected NAME=VALUE, where NAME has letters, digits, `_`, `-` or `.`".into()),
    }
}

/// A file's `{{name}}`s that no `--var` gave, with the example each blank holds, refused before any step runs.
fn missing_variables(file: &str, missing: &[variables::Blank]) -> Failure {
    let named: Vec<String> = missing
        .iter()
        .map(|b| match &b.example {
            Some(e) => format!("{} (like \"{e}\")", b.name),
            None => b.name.clone(),
        })
        .collect();
    let Failure::Rpc(mut error) = refused(&format!(
        "{file} needs {} nobody gave: {}",
        plural(missing.len() as u64, "variable"),
        named.join(", ")
    )) else {
        unreachable!()
    };
    let give: Vec<String> = missing
        .iter()
        .map(|b| format!("--var {}=VALUE", b.name))
        .collect();
    if let Some(data) = error.data.as_object_mut() {
        data.insert("hint".into(), json!(format!(
            "Add {} (MCP: vars). {{{{{}}}}} is filled in by phonedriver; variables are not secrets, so they may show in replies.",
            give.join(" "),
            variables::RUN
        )));
    }
    Failure::Rpc(error)
}

/// Why a saved secret cannot be typed, and what to do about it.
enum NoSecret {
    NoVariable,
    NotAllowed(String),
    Unset(String),
}

impl NoSecret {
    fn message(&self) -> String {
        match self {
            NoSecret::NoVariable => {
                "this step types a secret but names no environment variable".into()
            }
            NoSecret::NotAllowed(name) => format!(
                "{name} is not a variable a replay may type: its name must begin {}",
                variables::SECRET_PREFIX
            ),
            NoSecret::Unset(name) => format!("{name} is not set"),
        }
    }
}

/// The text a saved secret names: the value of the environment variable `name`, which must begin with the prefix a
/// replay may read.
fn secret_from_env(name: Option<&str>) -> Result<String, NoSecret> {
    let name = name.ok_or(NoSecret::NoVariable)?.to_string();
    if !name.starts_with(variables::SECRET_PREFIX) {
        return Err(NoSecret::NotAllowed(name));
    }
    std::env::var(&name)
        .ok()
        .filter(|t| !t.is_empty())
        .ok_or(NoSecret::Unset(name))
}

/// The action of a saved step with each secret it names filled in from this process's environment, and those
/// secrets. A `type` that is not a secret is returned as it is, and so is a `set` with no secret field.
fn with_secret(action: &Value) -> Result<(Value, Vec<String>), NoSecret> {
    let mut action = action.clone();
    let mut found = Vec::new();
    if action["kind"] == "type" && action["secret"] == true {
        let text = secret_from_env(action["secret_env"].as_str())?;
        if let Some(fields) = action.as_object_mut() {
            fields.remove("secret_env");
            fields.insert("text".into(), json!(text));
        }
        found.push(text);
    }
    if action["kind"] == "set"
        && let Some(fields) = action["fields"].as_array_mut()
    {
        for field in fields.iter_mut().filter(|f| f["secret"] == true) {
            let text = secret_from_env(field["secret_env"].as_str())?;
            if let Some(one) = field.as_object_mut() {
                one.remove("secret_env");
                one.insert("value".into(), json!(text));
            }
            found.push(text);
        }
    }
    Ok((action, found))
}

/// The parameters of a saved step that is not an action, without the `device` and `share` the file may hold: a step
/// runs on the replay's own device and lease, as an action step does.
/// The folder `PHONEDRIVER_FILES` names. The daemon refuses a `files` call without one, and says how to set it.
pub(crate) fn files_folder() -> Option<std::path::PathBuf> {
    std::env::var_os(variables::FILES)
        .filter(|f| !f.is_empty())
        .map(std::path::PathBuf::from)
}

/// What a step's `act` is told of the step after it (`ActParams::next`, decision D127): the element that step taps
/// or types into, and the screen it was saved on. A step saved by position, a wait, a key and a launch name none.
/// A tap on a Simulator whose reply says nothing was drawn and the tree is as it was: the touch was dropped, as one
/// is when an app has just been restarted and takes none yet (decision D531). A reason the reply gives (disabled,
/// covered, not responding) is an answer, not a drop.
fn touch_was_dropped(r: &Value) -> bool {
    r["changed"] == false
        && r["observation"]["changed"] != true
        && r["ok"] != false
        && matches!(
            r["nochange"]["reason"].as_str(),
            None | Some("undrawn" | "before")
        )
}

/// What a touch that drew nothing turned out to be once the Simulator answers promptly again.
enum Touch {
    /// The screen changed while the Simulator was catching up: the touch was queued, not lost.
    Landed,
    /// Two reads in a row came back quickly and the screen is as it was: the touch was dropped.
    Dropped,
}

/// Waits for a Simulator that stalled to answer again (two reads in a row each under a second, up to ten seconds)
/// and says whether the screen changed meanwhile (decision D531). A stall that outlasts the cap stops the run.
async fn simulator_answers(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
) -> Result<Touch, Failure> {
    const PROMPT: std::time::Duration = std::time::Duration::from_secs(1);
    const CAP: std::time::Duration = std::time::Duration::from_secs(10);
    let started = std::time::Instant::now();
    let mut quick = 0;
    loop {
        let read = std::time::Instant::now();
        let r = client
            .call("snapshot", with(json!({"diff": true, "no_settle": true})))
            .await?;
        if r["kind"] != "diff" || r["text"].as_str().is_some_and(|t| !t.is_empty()) {
            return Ok(Touch::Landed);
        }
        quick = if read.elapsed() < PROMPT {
            quick + 1
        } else {
            0
        };
        if quick == 2 {
            return Ok(Touch::Dropped);
        }
        if started.elapsed() >= CAP {
            return Err(refused(
                "the Simulator stopped answering for 10 s after the tap, so the tap was not repeated",
            ));
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}

fn touched_next(step: Option<&Value>) -> Option<Value> {
    let step = step.filter(|s| s["manual"].is_null() && s["method"] == "act")?;
    let action = &step["params"]["action"];
    let target = match action["kind"].as_str()? {
        "tap" => &action["target"],
        "type" => &action["into"],
        _ => return None,
    };
    if !target.is_object() || target.get("point").is_some() {
        return None;
    }
    let mut next = json!({"target": target});
    if !step["on"].is_null() {
        next["on"] = step["on"].clone();
    }
    Some(next)
}

/// A screenshot of `device`, as base64 of a PNG.
async fn screen_of(client: &mut Client, device: Value) -> Result<String, Failure> {
    let r = client
        .call("screenshot", json!({"inline": true, "device": device}))
        .await?;
    r["data_b64"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| Failure::Local("the daemon sent no picture of that screen".into()))
}

fn own_params(params: &Value) -> Value {
    let mut params = params.clone();
    if let Some(fields) = params.as_object_mut() {
        fields.remove("device");
        fields.remove("share");
        if fields.get("action").is_some_and(Value::is_null) {
            fields.remove("action");
        }
    }
    params
}

/// An `app` call as the daemon takes it. The daemon runs in a folder of its own, so an install's `path` goes absolute,
/// against `folder` (the MCP server's) or the working directory, and `given` keeps it as written for the saved step.
fn from_here(mut params: Value, folder: Option<&std::path::Path>) -> Result<Value, Failure> {
    if params["action"] == "install"
        && let Some(given) = params["path"].as_str().map(str::to_string)
    {
        let path = folder.map_or_else(|| PathBuf::from(&given), |f| f.join(&given));
        let path = std::path::absolute(path)
            .map_err(|e| Failure::Local(format!("cannot resolve {given}: {e}")))?;
        params["path"] = json!(path);
        params["given"] = json!(given);
    }
    Ok(params)
}

fn secret_hint(why: &NoSecret, n: usize, total: usize) -> String {
    let first = match why {
        NoSecret::NoVariable => format!(
            "Add \"secret_env\": \"{}1\" to the step and set it",
            variables::SECRET_PREFIX
        ),
        NoSecret::NotAllowed(_) => format!(
            "Rename the variable in the file to start with {} and set it",
            variables::SECRET_PREFIX
        ),
        NoSecret::Unset(name) => format!("Set {name} and replay again"),
    };
    let rest = if n < total {
        format!(
            "then replay the same file from step {} for the {} left.",
            n + 1,
            plural((total - n) as u64, "step")
        )
    } else {
        "it is the last step.".into()
    };
    let sep = if n < total { "," } else { ";" };
    format!("{first}, or type the secret yourself with `type --secret`{sep} {rest}")
}

/// Gives each typed secret of the steps about to be saved the name of the environment variable a replay reads it
/// from: `PHONEDRIVER_SECRET_1`, `_2`, ... in order. A person may rename them in the file.
pub(crate) fn name_secrets(steps: &mut [Value]) {
    let mut n = 0;
    for step in steps {
        let Some(action) = step.pointer_mut("/params/action") else {
            continue;
        };
        if action["kind"] == "type" && action["secret"] == true && action["secret_env"].is_null() {
            n += 1;
            action["secret_env"] = json!(format!("{}{n}", variables::SECRET_PREFIX));
        }
        if action["kind"] == "set"
            && let Some(fields) = action["fields"].as_array_mut()
        {
            for field in fields
                .iter_mut()
                .filter(|f| f["secret"] == true && f["secret_env"].is_null())
            {
                n += 1;
                field["secret_env"] = json!(format!("{}{n}", variables::SECRET_PREFIX));
            }
        }
    }
}

/// `save --as`: the steps each person's device kept since its last save, as one scene in the order they were done
/// (decision D341).
async fn save_scene(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    file: &std::path::Path,
    people: &[(String, String)],
    g: &Globals,
) -> Result<String, Failure> {
    let shown = file.display().to_string();
    if people.len() < 2 {
        return Err(Failure::Local(
            "`save --as` saves a scene of two or more devices; save one device's steps with `--device`".into(),
        ));
    }
    if paths::named(file).is_some() {
        return Err(Failure::Local(format!(
            "a scene is not a path of one app: save it outside {}/",
            paths::DIR
        )));
    }
    let names: Vec<String> = people.iter().map(|(n, _)| n.clone()).collect();
    let Some(cast) = crate::scene::bind(&shown, &names, people, client, with).await? else {
        unreachable!("bind answers None only with no names and no people")
    };
    let mut kept = Vec::new();
    let mut over = false;
    for (name, _) in people {
        let mut params = with(json!({"keep": true}));
        params["device"] = cast.of(name);
        let r = client.call("journal", params).await?;
        over |= r["over"] == true;
        let steps = r["steps"].as_array().cloned().unwrap_or_default();
        let order = r["order"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_u64)
            .collect();
        kept.push((name.clone(), steps, order));
    }
    let counts: Vec<(String, usize)> = kept.iter().map(|(n, s, _)| (n.clone(), s.len())).collect();
    let mut steps = crate::scene::merged(kept);
    crate::scene::name_screens(&mut steps, &cast);
    name_secrets(&mut steps);
    let held = client.call("expect", json!({})).await?;
    keep_orders(&mut steps, &held["orders"], &g.expect).map_err(Failure::Local)?;
    if !steps.is_empty() {
        store_steps(file, &steps)
            .map_err(|e| Failure::Local(format!("cannot write {shown}: {e}")))?;
        for (name, n) in counts.iter().filter(|(_, n)| *n > 0) {
            let mut params = with(json!({"drop": n}));
            params["device"] = cast.of(name);
            client.call("journal", params).await?;
        }
    }
    if g.json {
        return Ok(json!({"path": file, "steps": steps.len(), "over": over}).to_string());
    }
    let mut out = show_saved(&shown, &steps, over);
    if steps.is_empty() {
        return Ok(out);
    }
    let idle: Vec<&str> = counts
        .iter()
        .filter(|(_, n)| *n == 0)
        .map(|(name, _)| name.as_str())
        .collect();
    let bound: Vec<(String, String)> = people
        .iter()
        .filter(|(name, _)| !idle.contains(&name.as_str()))
        .cloned()
        .collect();
    if !idle.is_empty() {
        out.push_str(&format!(
            "\n{} did nothing since the last save, so the scene has no step for them",
            idle.join(" and ")
        ));
    }
    out.push_str(&format!(
        "\nreplay the scene with `phonedriver replay {shown}{}`",
        crate::scene::flags(&bound)
    ));
    Ok(out)
}

/// `save`: the steps that went into the file, one line each, and how many of them a replay cannot be sure of.
pub(crate) fn show_saved(path: &str, steps: &[Value], over: bool) -> String {
    if steps.is_empty() {
        return format!(
            "nothing to save: this session has done no action since its last save ({path} is as it was)"
        );
    }
    let mut out = format!("saved {} to {path}", plural(steps.len() as u64, "step"));
    for (i, step) in steps.iter().enumerate() {
        let what = Replay::describe(step);
        let cut: String = what.chars().take(SAVED_STEP_CHARS).collect();
        let more = if cut.len() < what.len() { "…" } else { "" };
        out.push_str(&format!("\n{}. {cut}{more}", i + 1));
    }
    if steps.len() > 1 {
        out.push_str(
            "\nthe file holds one step a line: delete the line of a step that was a detour",
        );
    }
    if let Some(text) = steps.last().and_then(paths::lands_on) {
        out.push_str(&format!(
            "\nit is a path: the last step waits for {text}, the screen this run ended on, and `launch` names the path. Edit that line if another text tells the screen better."
        ));
    }
    let unread: Vec<String> = steps
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            let a = &s["params"]["action"];
            let text = a["text"]
                .as_str()
                .filter(|t| a["kind"] == "type" && !t.is_empty())?;
            let read = steps[i..].iter().any(|later| {
                later["params"]["condition"]["appears"]["text"] == text
                    || later["params"]["equals"] == text
            });
            let cut: String = text.chars().take(SAVED_STEP_CHARS).collect();
            let more = if cut.len() < text.len() { "…" } else { "" };
            (!read).then(|| format!("\"{cut}{more}\""))
        })
        .collect();
    if !unread.is_empty() {
        out.push_str(&format!(
            "\nno step reads back {} after typing it: to check what the app kept, end with a `check` of its label that `equals` it, or a `wait` for it, on a screen that shows it (`wait` matches a phone number however the app formats it)",
            unread.join(", ")
        ));
    }
    for note in replay_notes(steps) {
        out.push('\n');
        out.push_str(&note);
    }
    if over {
        out.push_str(&format!(
            "\nonly the first {} steps were kept",
            crate::daemon::journal::MAX
        ));
    }
    out
}

/// What a replay of `steps` cannot do by itself: taps by position, secrets to set, steps only a person can do, and
/// hand-offs. `save` and `why` say the same (decision D275).
pub(crate) fn replay_notes(steps: &[Value]) -> Vec<String> {
    let count = |field: &str| steps.iter().filter(|s| !s[field].is_null()).count() as u64;
    let mut notes = Vec::new();
    let by_position = count("by_position");
    if by_position > 0 {
        notes.push(format!(
            "{by_position} of them tap a position, because no text singles out the element: they hold only while the layout does"
        ));
    }
    let names: Vec<&str> = steps
        .iter()
        .flat_map(|s| {
            let action = &s["params"]["action"];
            let fields = action["fields"].as_array().into_iter().flatten();
            action["secret_env"]
                .as_str()
                .into_iter()
                .chain(fields.filter_map(|f| f["secret_env"].as_str()))
        })
        .collect();
    if !names.is_empty() {
        notes.push(format!(
            "the secret text is not in the file: set {} before replaying (rename a variable in the file if you like)",
            names.join(", ")
        ));
    }
    let manual = count("manual");
    if manual > 0 {
        notes.push(format!(
            "{manual} of them need a person or a model (a secret): a replay stops there"
        ));
    }
    let handoffs = steps
        .iter()
        .filter(|s| s["params"]["condition"]["human"].is_object())
        .count();
    if handoffs > 0 {
        notes.push(format!(
            "{handoffs} of them hand the phone to a person: a replay tells them and waits, and one with no terminal stops there"
        ));
    }
    notes
}

/// A listing as lines, `Download/report.pdf · 48213 bytes · 3m ago`, newest first, then how many older files were
/// left out. `folder` is the one folder that was asked for.
fn listed(files: &[Value], r: &Value, folder: Option<&str>) -> String {
    let now = r["now"].as_u64().unwrap_or_default();
    let mut lines: Vec<String> = files
        .iter()
        .filter_map(|f| serde_json::from_value::<phonedriver_core::files::Entry>(f.clone()).ok())
        .map(|f| f.line(now))
        .collect();
    let more = r["more"].as_u64().unwrap_or_default();
    if lines.is_empty() {
        let places = phonedriver_core::files::PULL_FROM.join(", ");
        lines.push(format!("no files in {}", folder.unwrap_or(&places)));
    }
    if let Some(unnamed) = r["unnamed"].as_u64() {
        lines.push(format!(
            "left out for their names: {unnamed} (a name with a quote, `$` or a control character, or over 200 bytes, cannot be pulled)"
        ));
    }
    if more > 0 {
        lines.push(format!("{more} more, older"));
        if folder.is_none() {
            lines
                .push("hint: `phonedriver files list DCIM/Camera` shows more of one folder".into());
        }
    }
    lines.join("\n")
}

/// The landmark of a run about to be saved as a path of `app` (decision D118): a wait for what the screen it ended
/// on shows. Refused for an app the run was never in, so a mistyped id does not hide the path from `launch`, and on
/// a screen with no text to tell it by.
async fn arrival(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    file: &std::path::Path,
    app: &str,
    steps: &[Value],
    before: Option<&[Value]>,
) -> Result<Value, Failure> {
    let screen = client
        .call("snapshot", with(json!({"elements": true})))
        .await?;
    let was_in = paths::apps(steps, screen["header"]["app"]["id"].as_str());
    if !was_in.contains(app) {
        let apps: Vec<&str> = was_in.into_iter().collect();
        return Err(Failure::Local(format!(
            "{} would be a path of {app}, and this run was never in {app}: it was in {}. Name the folder after the app's id.",
            file.display(),
            apps.join(", ")
        )));
    }
    paths::landmark_after(
        screen["elements"].as_array().map_or(&[][..], Vec::as_slice),
        before,
    )
    .ok_or_else(|| {
        Failure::Local(format!(
            "{} was not saved: a path ends by waiting for the screen it arrived on, and this screen shows no text to tell it by. End the run on a screen with a title, or save it outside {}/ as plain steps.",
            file.display(),
            paths::DIR
        ))
    })
}

/// A steps file being run again.
pub(crate) struct Replay {
    pub file: String,
    pub steps: Vec<Value>,
    pub from: usize,
    pub screens: Option<PathBuf>,
    pub run: Option<String>,
    pub any_build: bool,
    /// Stop at a step after which the app crashed, with the crash in the failure's `crashed` (decision D235).
    pub stop_at_crash: bool,
    /// The last step to run, when not the file's last.
    pub until: Option<usize>,
    /// Go on after an assertion that failed, and answer with all that did (decision D383).
    pub keep_going: bool,
    /// Find the control of a step again when it is gone (decision D385), and write the steps back when asked.
    pub heal: bool,
    pub write: bool,
    /// The steps whose target holds a blank: what fills it is the caller's word, so none of them is healed (D665).
    blanked: std::collections::BTreeSet<usize>,
    /// The people the steps name, when the file is a scene (decision D340).
    pub names: Vec<String>,
    /// The device given to each of them.
    pub people: Vec<(String, String)>,
    /// Reads the screen after each step, for `matrix --text`.
    pub probe: Option<crate::matrix::Probe>,
    /// Where a `shot` step puts its picture, for `store-shots`.
    pub shots: Option<crate::storeshots::Sink>,
    /// Interruptions between the steps, for `--chaos`.
    pub chaos: Option<crate::chaos::Chaos>,
    /// Reads the screen, picture and time after each step, for `diff-builds`.
    pub watch: Option<crate::diffbuilds::Watch>,
    /// Where a step's install path is looked for: the MCP server's folder, else the working directory.
    pub folder: Option<PathBuf>,
}

/// A replayed step's outcome after its reply was turned into a failure or its touch sent again, still saying the
/// crash that reply held: the daemon counts it as said and no later reply names it (decision D861).
fn keeping_crash(
    outcome: Result<Value, Failure>,
    crashed: Option<Value>,
    simulator: bool,
) -> Result<Value, Failure> {
    let Some(crashed) = crashed else {
        return outcome;
    };
    let note = crash_note(&json!({ "crashed": crashed }));
    match outcome {
        Ok(mut r) => {
            if r["crashed"].is_null() {
                r["crashed"] = crashed;
            } else if r["crashed"] != crashed {
                let said = r["summary"].as_str().unwrap_or_default();
                r["summary"] = json!(format!("{said}{note}"));
            }
            Ok(r)
        }
        Err(Failure::Rpc(mut e)) => {
            match e.data.as_object_mut() {
                Some(data) if !data.contains_key("fault") => {
                    data.insert("fault".into(), crashed);
                    if simulator {
                        data.insert("simulator".into(), json!(true));
                    }
                }
                _ => e.message.push_str(&note),
            }
            Err(Failure::Rpc(e))
        }
        Err(Failure::Local(m)) => Err(Failure::Local(format!("{m}{note}"))),
        Err(report) => Err(report),
    }
}

/// ` · crashed: <what>` for a replayed step after which the app stopped, so a replay of a bug report shows the bug.
fn crash_note(reply: &Value) -> String {
    let kind = match reply["crashed"]["not_responding"] == true {
        true => "not responding",
        false => "crashed",
    };
    reply["crashed"]["what"]
        .as_str()
        .map(|what| format!(" · {kind}: {what}"))
        .unwrap_or_default()
}

/// The lines a reply ends with for an app that crashed or that Android declared unanswering. A Simulator's logs cannot
/// be read, so its crash points at `why` while macOS has written no report, and else at nothing.
pub(crate) fn fault_lines(c: &Crashed, simulator: bool) -> String {
    let when = match c.earlier {
        true => "before this action, and no reply has said so",
        false => "during this action",
    };
    let Crashed { app, what, .. } = c;
    if c.not_responding {
        return format!(
            "not responding: {app} stopped answering {when}: {what}\nhint: `snapshot` shows what is in front now; if Android put its \"isn't responding\" dialog up, its buttons close the app or wait for it"
        );
    }
    let hint = if !simulator {
        format!("\nhint: `phonedriver logs {app}` prints its last log lines")
    } else if what.starts_with("exited on ") || what.ends_with("no crash report yet") {
        "\nhint: `phonedriver why --text` names the function once macOS has written the report"
            .into()
    } else {
        String::new()
    };
    format!("crashed: {app} stopped {when}: {what}{hint}")
}

/// The screen after a replayed step against the screenshot kept for it.
enum Screen {
    Kept,
    /// With what was left out of the comparison.
    Same(Vec<String>),
    /// Pixels changed in this many regions and no text did.
    Silent(usize, Vec<String>),
}

impl Replay {
    /// The steps of `file` from step `from`, its blanks filled with `vars` and a new `{{run}}` id.
    pub fn read(
        file: &std::path::Path,
        from: usize,
        vars: Vec<(String, String)>,
    ) -> Result<Replay, Failure> {
        let text = std::fs::read_to_string(file)
            .map_err(|e| Failure::Local(format!("cannot read {}: {e}", file.display())))?;
        Replay::parse(&file.display().to_string(), &text, from, vars)
    }

    /// `read` for steps already in hand, named `name` in what is said of them. A line that starts with `#` is a
    /// note, not a step.
    pub fn parse(
        name: &str,
        text: &str,
        from: usize,
        vars: Vec<(String, String)>,
    ) -> Result<Replay, Failure> {
        let (lines, steps): (Vec<usize>, Vec<Value>) = text
            .lines()
            .enumerate()
            .filter(|(_, l)| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
            .map(|(i, l)| {
                serde_json::from_str::<Value>(l)
                    .map(|step| (i + 1, step))
                    .map_err(|e| {
                        Failure::Local(format!("line {} of {name} is not a step: {e}", i + 1))
                    })
            })
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .unzip();
        let names = crate::scene::names(name, &steps, &lines).map_err(Failure::Local)?;
        let mut values: std::collections::BTreeMap<String, String> = vars.into_iter().collect();
        if values.contains_key(variables::RUN) {
            return Err(Failure::Local(format!(
                "`{}` is filled in by phonedriver, with a new id for each replay; choose another name",
                variables::RUN
            )));
        }
        let id = variables::run_id();
        values.insert(variables::RUN.into(), id.clone());
        let name = name.to_string();
        let blanked = steps
            .iter()
            .enumerate()
            .filter(|(_, step)| {
                ["target", "into"]
                    .iter()
                    .any(|field| !variables::names_in(&step["params"]["action"][field]).is_empty())
            })
            .map(|(i, _)| i)
            .collect();
        let (steps, used) = variables::fill(&steps, from, &values)
            .map_err(|missing| missing_variables(&name, &missing))?;
        Ok(Replay {
            file: name,
            steps,
            from,
            screens: None,
            any_build: false,
            run: used.contains(variables::RUN).then_some(id),
            stop_at_crash: false,
            until: None,
            keep_going: false,
            heal: false,
            write: false,
            blanked,
            names,
            people: Vec::new(),
            probe: None,
            shots: None,
            chaos: None,
            watch: None,
            folder: None,
        })
    }

    /// What a step does, in words that do not depend on the refs of the run it was saved from.
    pub(crate) fn describe(step: &Value) -> String {
        if let Some(who) = step[crate::scene::WHO].as_str() {
            let mut own = step.clone();
            if let Some(fields) = own.as_object_mut() {
                fields.remove(crate::scene::WHO);
            }
            return format!("{who}: {}", Replay::describe(&own));
        }
        if let Some(what) = step["manual"].as_str() {
            return what.to_string();
        }
        let params = &step["params"];
        let action = &params["action"];
        let target =
            |t: &Value| match (t["text"].as_str(), t["id"].as_str(), t["point"].as_object()) {
                (Some(text), ..) => format!(" \"{text}\""),
                (None, Some(id), _) => format!(" {id}"),
                (None, None, Some(p)) => format!(" {},{}", p["x"], p["y"]),
                _ => String::new(),
            };
        match step["method"].as_str().unwrap_or_default() {
            "act" if action["kind"] == "set" => {
                let fields: Vec<String> = action["fields"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|f| {
                        let name = match (
                            f["field"]["text"].as_str(),
                            f["field"]["id"].as_str(),
                            f["field"]["point"].as_object(),
                        ) {
                            (Some(text), ..) => text.to_string(),
                            (None, Some(id), _) => id.to_string(),
                            (None, None, Some(p)) => format!("{},{}", p["x"], p["y"]),
                            _ => String::new(),
                        };
                        match (f["secret_env"].as_str(), f["value"].as_str()) {
                            (Some(var), _) => format!("\"{name}=${var}\""),
                            (None, Some(value)) => format!("\"{name}={value}\""),
                            (None, None) => format!("\"{name}\""),
                        }
                    })
                    .collect();
                format!("set {}", fields.join(" "))
            }
            "act" => {
                let kind = action["kind"].as_str().unwrap_or("act");
                let what = match (action["url"].as_str(), action["app"].as_str()) {
                    (Some(url), Some(app)) => format!(" {url} --app {app}"),
                    _ => ["app", "url", "key", "direction"]
                        .iter()
                        .find_map(|f| action[*f].as_str())
                        .map(|v| format!(" {v}"))
                        .unwrap_or_default(),
                };
                let typed = match (action["secret_env"].as_str(), action["text"].as_str()) {
                    (Some(name), _) => format!(" secret ${name}"),
                    (None, Some(t)) => format!(" \"{t}\""),
                    (None, None) => String::new(),
                };
                let on = ["target", "into", "until", "from", "at"]
                    .iter()
                    .map(|f| target(&action[*f]))
                    .find(|t| !t.is_empty())
                    .unwrap_or_default();
                let into = if typed.is_empty() || on.is_empty() {
                    ""
                } else {
                    " into"
                };
                let collect = action["collect"]
                    .as_u64()
                    .map(|n| format!(" --collect {n}"))
                    .unwrap_or_default();
                let select = action["select"]
                    .as_str()
                    .map(|v| format!(" --select {v}"))
                    .unwrap_or_default();
                format!("{kind}{what}{typed}{into}{on}{collect}{select}")
            }
            "assert" => crate::assertion::describe(params),
            "check" => match params["equals"].as_str() {
                Some(e) => format!("check{} = \"{e}\"", target(&params["target"])),
                None => format!("check{}", target(&params["target"])),
            },
            "wait" => {
                let c = &params["condition"];
                if let Some(state) = c["vpn"].as_str() {
                    return format!("wait vpn:{state}");
                }
                if let Some(pattern) = c["log"]["pattern"].as_str() {
                    return format!("wait log:{pattern}");
                }
                if let Some(pattern) = c["notification"]["pattern"].as_str() {
                    return format!("wait notification:{pattern}");
                }
                if let Some(text) = c["request"].as_str() {
                    return format!("wait request:{text}");
                }
                if let Some(what) = c["human"]["what"].as_str() {
                    return format!("wait for a person: {what}");
                }
                match (target(&c["appears"]), target(&c["gone"])) {
                    (appears, _) if !appears.is_empty() => format!("wait{appears}"),
                    (_, gone) if !gone.is_empty() => format!("wait gone:{}", gone.trim_start()),
                    _ => "wait settled".into(),
                }
            }
            "shell" => format!("shell {}", params["command"].as_str().unwrap_or_default()),
            "posture" => format!("posture {}", params["state"].as_str().unwrap_or_default()),
            "network" => match params["profile"].as_str() {
                Some(name) => format!("network {name}"),
                None => "network clear".into(),
            },
            "location" => match (params["at"].as_str(), params["route"].as_str()) {
                (Some(at), _) => format!("location {at}"),
                (None, Some(route)) => format!(
                    "location walk {}",
                    route
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .chars()
                        .take(40)
                        .collect::<String>()
                ),
                _ => "location clear".into(),
            },
            "camera" => match (
                params["qr"].as_str(),
                params["from"].as_str().or(params["from_device"].as_str()),
            ) {
                (Some(text), _) => format!("camera show qr:{text}"),
                (None, Some(from)) => format!("camera shows the screen of {from}"),
                _ if params["clear"] == true => "camera clear".into(),
                _ => "camera show".into(),
            },
            "app" => {
                let target = ["path", "app"]
                    .iter()
                    .find_map(|f| params[*f].as_str())
                    .map(|v| format!(" {v}"))
                    .unwrap_or_default();
                let permissions: String = params["permissions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|p| format!(" {p}"))
                    .collect();
                format!(
                    "apps {}{target}{permissions}",
                    params["action"].as_str().unwrap_or_default()
                )
            }
            "shot" => format!("shot \"{}\"", params["name"].as_str().unwrap_or_default()),
            method => format!("{method} {params}"),
        }
    }

    /// Runs one saved action. Typed text must be confirmed in its field, as a live `type` reply confirms it: a step
    /// whose field shows other text, or whose text cannot be confirmed, fails. A `type --submit` is sent without its
    /// Enter, which goes out only once the text is confirmed, because a field that closes on Enter leaves nothing to
    /// confirm and a wrong number would already be saved.
    async fn act(
        client: &mut Client,
        act: &(dyn Fn(Value) -> Value + Sync),
        mut action: Value,
        on: &Value,
        secret_field_only: Option<bool>,
        next: Option<Value>,
        saved: &Value,
    ) -> Result<Value, Failure> {
        let typing = action["kind"] == "type";
        let submit = typing && action["submit"] == true;
        if submit {
            action["submit"] = json!(false);
        }
        let mut params = act(action);
        add_saved_orders(&mut params, saved).map_err(Failure::Local)?;
        if !on.is_null() {
            params["on"] = on.clone();
        }
        if let Some(next) = next.as_ref().filter(|_| !submit) {
            params["next"] = next.clone();
        }
        if let Some(only) = secret_field_only {
            params["secret_field_only"] = json!(only);
        }
        let mut r = client.call("act", params).await?;
        if typing && r["verified"] != true {
            let u = &r["unverified"];
            let mut why = String::from(if r["verified"] == false {
                "the text did not land as typed"
            } else {
                "nothing on screen confirms the text landed"
            });
            if let Some(shows) = u["shows"].as_str() {
                why.push_str(&format!(": {shows}"));
            }
            if let Some(hint) = u["hint"].as_str() {
                why.push_str(&format!(" ({hint})"));
            }
            return Err(refused(&why));
        }
        if r["verified"] == false
            && r["summary"]
                .as_str()
                .is_some_and(|w| w.starts_with(crate::wire::NOT_CONFIRMED))
        {
            let mut why = r["summary"].as_str().unwrap_or_default().to_string();
            if let Some(hint) = r["unverified"]["hint"].as_str() {
                why.push_str(&format!(" ({hint})"));
            }
            return Err(refused(&why));
        }
        if submit {
            let mut enter = act(json!({"kind": "press", "key": "enter"}));
            add_saved_orders(&mut enter, saved).map_err(Failure::Local)?;
            if let Some(next) = next {
                enter["next"] = next;
            }
            let enter = client.call("act", enter).await?;
            let summary = format!(
                "{}, then {}",
                r["summary"].as_str().unwrap_or("typed"),
                enter["summary"].as_str().unwrap_or("pressed enter")
            );
            let changed = r["changed"] == true || enter["changed"] == true;
            r = enter;
            r["summary"] = json!(summary);
            r["changed"] = json!(changed);
            r["verified"] = json!(true);
        }
        Ok(r)
    }

    /// Refuses before any step runs when an app the steps launch is installed in another build than the one they
    /// were saved on: their screens may have changed. One read per app.
    async fn same_builds(
        &self,
        client: &mut Client,
        with: &(dyn Fn(&Value, Value) -> Value + Sync),
    ) -> Result<(), Failure> {
        let mut checked = std::collections::BTreeSet::new();
        for step in &self.steps[self.from - 1..] {
            let (Some(app), Some(saved)) = (
                step["params"]["action"]["app"].as_str(),
                step["build"].as_str(),
            ) else {
                continue;
            };
            let params = with(step, json!({"app": app}));
            if !checked.insert((params["device"].to_string(), app)) {
                continue;
            }
            let now = client.call("build", params).await?;
            let Some(now) = now["build"].as_str().filter(|b| *b != saved) else {
                continue;
            };
            let whose = step[crate::scene::WHO]
                .as_str()
                .map(|who| format!(" on {who}'s device"))
                .unwrap_or_default();
            let Failure::Rpc(mut error) = refused(&format!(
                "{} was saved on {app} {saved}, and {now} is installed{whose}: {ANOTHER_BUILD}",
                self.file
            )) else {
                unreachable!()
            };
            if let Some(data) = error.data.as_object_mut() {
                data.insert(
                    "hint".into(),
                    json!("Replay with --any-build (MCP: any_build) to run it on this build, or save the steps again on it."),
                );
            }
            return Err(Failure::Rpc(error));
        }
        Ok(())
    }

    pub async fn play(
        &self,
        client: &mut Client,
        act: &(dyn Fn(Value) -> Value + Sync),
        with: &(dyn Fn(Value) -> Value + Sync),
        json: bool,
    ) -> Result<String, Failure> {
        let total = self.steps.len();
        if self.from == 0 || self.from > total {
            return Err(Failure::Local(format!(
                "{} has {}; there is no step {}",
                self.file,
                plural(total as u64, "step"),
                self.from
            )));
        }
        let cast = crate::scene::bind(&self.file, &self.names, &self.people, client, with).await?;
        let device = match &cast {
            Some(_) => Value::Null,
            None => client.call("device", with(json!({}))).await?["device"].take(),
        };
        let on = |step: &Value, mut params: Value| {
            params["device"] = cast
                .as_ref()
                .map_or_else(|| device.clone(), |c| c.device(step));
            params
        };
        let last = self.until.map_or(total, |u| u.clamp(self.from, total));
        if cast.is_some() {
            for (i, step) in self.steps.iter().enumerate().take(last).skip(self.from - 1) {
                if let Err(why) = with_secret(&step["params"]["action"]) {
                    return Err(refused(&format!(
                        "no step ran: step {} of {total} ({}) needs a secret, and {}",
                        i + 1,
                        Replay::describe(step),
                        why.message()
                    )));
                }
            }
        }
        if !self.any_build {
            self.same_builds(client, &|step: &Value, params: Value| {
                on(step, with(params))
            })
            .await?;
        }
        let started = std::time::Instant::now();
        let any_field = std::env::var(variables::SECRET_ANY_FIELD).is_ok_and(|v| v == "1");
        let mut typed = Vec::new();
        let mut done = Vec::new();
        let mut last_act = None;
        let mut held: Vec<Value> = Vec::new();
        let mut failed: Vec<Value> = Vec::new();
        let mut healed: Vec<Value> = Vec::new();
        let (mut kept, mut same) = (0u64, 0u64);
        for (i, step) in self.steps.iter().enumerate().take(last).skip(self.from - 1) {
            let (act, with) = (&|action| on(step, act(action)), &|params| {
                on(step, with(params))
            });
            let mut hint = None;
            let mended;
            let mut mended_note = None;
            let step = if self.heal && !self.blanked.contains(&i) {
                match heal_step(client, with, step).await {
                    Ok(Some((new, record))) => {
                        mended_note = record["why"].as_str().map(str::to_string);
                        healed.push(json!({"step": i, "field": record["field"], "target": record["target"], "near": record["near"], "why": record["why"]}));
                        mended = new;
                        &mended
                    }
                    Ok(None) => step,
                    Err(failure) => {
                        return Err(self
                            .stopped(client, with, i + 1, &done, failure, None, &typed)
                            .await);
                    }
                }
            } else {
                step
            };
            crate::client::doing(format!("step {} of {total}", i + 1));
            if let Some(chaos) = &self.chaos
                && i + 1 > self.from
                && !crate::chaos::spends_or_deletes(&Replay::describe(step))
                && let Some(kind) = chaos.pick(i + 1)
            {
                chaos.inject(client, with, i + 1, kind).await?;
            }
            let outcome = match (step["manual"].as_str(), step["method"].as_str()) {
                (Some(what), _) => Err(refused(what)),
                (None, Some("act")) => match with_secret(&step["params"]["action"]) {
                    Ok((action, secret)) => {
                        let field_only = (!secret.is_empty()).then_some(!any_field);
                        typed.extend(secret);
                        let next =
                            self.screens
                                .is_none()
                                .then(|| {
                                    touched_next(self.steps.get(i + 1).filter(|n| {
                                        n[crate::scene::WHO] == step[crate::scene::WHO]
                                    }))
                                })
                                .flatten();
                        let again = (step["changed"] == true
                            && action["kind"] == "tap"
                            && on(step, json!({}))["device"]
                                .as_str()
                                .is_some_and(|id| id.starts_with("sim:")))
                        .then(|| (action.clone(), next.clone()));
                        let first = Replay::act(
                            client,
                            act,
                            action,
                            &step["on"],
                            field_only,
                            next,
                            &step["expect"],
                        )
                        .await;
                        match (first, again) {
                            (Ok(mut r), Some((action, next))) if touch_was_dropped(&r) => {
                                crate::client::doing(format!(
                                    "step {} of {total}, checking the first touch",
                                    i + 1
                                ));
                                let crashed = r.get("crashed").cloned();
                                let second = match simulator_answers(client, with).await {
                                    Err(why) => Err(why),
                                    Ok(Touch::Landed) => {
                                        let said = r["summary"].as_str().unwrap_or_default();
                                        r["summary"] = json!(format!(
                                            "{said} (the first touch landed late; not tapped again)"
                                        ));
                                        r["changed"] = json!(true);
                                        Ok(r)
                                    }
                                    Ok(Touch::Dropped)
                                        if r["summary"].as_str().is_some_and(|s| {
                                            s.contains("approved by the human")
                                        }) =>
                                    {
                                        Err(refused(
                                            "the tap the person allowed drew nothing; it is not sent again, because it may have done what it was allowed to do: `snapshot` to see, and replay from this step with a new approval if it did not",
                                        ))
                                    }
                                    Ok(Touch::Dropped) => Replay::act(
                                        client,
                                        act,
                                        action,
                                        &step["on"],
                                        field_only,
                                        next,
                                        &step["expect"],
                                    )
                                    .await
                                    .map(|mut r| {
                                        let said = r["summary"].as_str().unwrap_or_default();
                                        r["summary"] = json!(format!(
                                            "{said} (tapped again: the first touch drew nothing)"
                                        ));
                                        r
                                    }),
                                };
                                keeping_crash(second, crashed, true)
                            }
                            (first, _) => first,
                        }
                    }
                    Err(why) => {
                        hint = Some(secret_hint(&why, i + 1, total));
                        Err(refused(&why.message()))
                    }
                },
                (None, Some("wait"))
                    if step["params"]["condition"]["human"].is_object()
                        && !crate::client::can_ask_a_person() =>
                {
                    hint = Some(format!(
                        "Run the replay in a terminal, or have the person do this by hand and replay with `--from {}`.",
                        i + 2
                    ));
                    Err(refused(&format!(
                        "a person is needed here, and this run has no terminal to ask them on: {}",
                        step["params"]["condition"]["human"]["what"]
                            .as_str()
                            .unwrap_or_default()
                    )))
                }
                (None, Some("assert")) => {
                    let mut params = own_params(&step["params"]);
                    let folder = std::path::Path::new(&self.file)
                        .parent()
                        .unwrap_or(std::path::Path::new(""));
                    let named = params["baseline"].as_str().map(crate::assertion::beside);
                    match named {
                        Some(Err(why)) => Err(refused(&why)),
                        _ => match crate::assertion::attach_baseline(&mut params, folder) {
                            Ok(()) => client.call("assert", with(params)).await,
                            Err(failure) => Err(failure),
                        },
                    }
                }
                (
                    None,
                    Some(
                        method @ ("wait" | "check" | "shell" | "setting" | "location" | "network"
                        | "posture"),
                    ),
                ) => client.call(method, with(own_params(&step["params"]))).await,
                (None, Some("app")) => {
                    match from_here(own_params(&step["params"]), self.folder.as_deref()) {
                        Ok(params) => client.call("app", with(params)).await,
                        Err(e) => Err(e),
                    }
                }
                (None, Some("camera")) => {
                    let mut params = own_params(&step["params"]);
                    let from = params
                        .as_object_mut()
                        .and_then(|p| p.remove("from"))
                        .and_then(|f| f.as_str().map(str::to_string));
                    match (from, &cast) {
                        (Some(name), Some(c)) if !c.has(&name) => Err(refused(&format!(
                            "this step shows {name}'s screen, and {name} is not in this scene"
                        ))),
                        (Some(name), cast) => {
                            let device = cast.as_ref().map_or_else(|| json!(name), |c| c.of(&name));
                            match screen_of(client, device).await {
                                Ok(image) => {
                                    params["image_b64"] = json!(image);
                                    params["from"] = json!(name);
                                    client.call("camera", with(params)).await
                                }
                                Err(e) => Err(e),
                            }
                        }
                        (None, _) => client.call("camera", with(params)).await,
                    }
                }
                (None, Some("shot")) => {
                    crate::storeshots::take(self.shots.as_ref(), client, with, &step["params"])
                        .await
                }
                (None, Some("files")) => {
                    let mut params = own_params(&step["params"]);
                    if let Some(folder) = files_folder() {
                        params["folder"] = json!(folder);
                    }
                    client.call("files", with(params)).await
                }
                _ => Err(refused("this is not a step this version can run")),
            };
            let crashed = outcome
                .as_ref()
                .ok()
                .and_then(|r| r.get("crashed").cloned());
            let outcome = outcome.and_then(|r| match unexpected_exit(step, &r) {
                Some(why) => Err(refused(&why)),
                None => Ok(r),
            });
            let outcome = match outcome {
                Ok(r)
                    if step["changed"] == true
                        && r["changed"] == false
                        && step["params"]["action"]["kind"] != "set"
                        && step["params"]["action"]["until"].is_null()
                        && !(self.stop_at_crash && r["crashed"].is_object()) =>
                {
                    Err(refused(
                        "it changed nothing this time; when it was saved it changed the screen",
                    ))
                }
                other => other,
            };
            let simulator = on(step, json!({}))["device"]
                .as_str()
                .is_some_and(|id| id.starts_with("sim:"));
            let outcome = keeping_crash(outcome, crashed, simulator);
            if self.stop_at_crash
                && let Ok(r) = &outcome
                && let Some(what) = r["crashed"]["what"].as_str()
            {
                let hung = r["crashed"]["not_responding"] == true;
                let app = r["crashed"]["app"].as_str().unwrap_or_default();
                let why = refused(&match hung {
                    true => format!("{app} {STOPPED_ANSWERING}: {what}"),
                    false => format!("{app} crashed: {what}"),
                });
                let mut failure = self
                    .stopped(client, with, i + 1, &done, why, None, &typed)
                    .await;
                if let Failure::Rpc(e) = &mut failure
                    && let Some(data) = e.data.as_object_mut()
                {
                    let key = if hung { "not_responding" } else { "crashed" };
                    data.insert(key.into(), json!(what));
                }
                return Err(failure);
            }
            let replied = outcome.as_ref().ok().map(|r| {
                let ms = |key: &str| r[key].as_u64().and_then(|ms| u32::try_from(ms).ok());
                (
                    (
                        ms("settle_ms"),
                        ms("drawn_ms"),
                        r["perf"]["stall_ms"]
                            .as_u64()
                            .and_then(|ms| u32::try_from(ms).ok()),
                    ),
                    r["crashed"]["what"].as_str().map(str::to_string),
                )
            });
            let mut line = match outcome {
                Ok(r) => {
                    let line = format!(
                        "{}. {}{}{}",
                        i + 1,
                        cast.as_ref().map(|c| c.who(step)).unwrap_or_default(),
                        r["summary"]
                            .as_str()
                            .map_or_else(|| Replay::describe(step), str::to_string),
                        if r["verified"] == true {
                            " · verified"
                        } else {
                            ""
                        }
                    );
                    let line = match &mended_note {
                        Some(why) => format!("{line} · healed: {why}"),
                        None => line,
                    };
                    let line = line + &crash_note(&r);
                    if is_assertion(step) {
                        held.push(json!({
                            "step": i + 1,
                            "ok": true,
                            "summary": r["summary"],
                        }));
                    }
                    if paths::arrival(step).is_none() {
                        last_act = (step["method"] == "act").then_some(r);
                    }
                    line
                }
                Err(Failure::Rpc(e))
                    if self.keep_going
                        && is_assertion(step)
                        && matches!(e.code, -32032 | -32027) =>
                {
                    failed.push(json!({
                        "step": i + 1,
                        "ok": false,
                        "kind": e.data["kind"],
                        "expected": e.data["expected"],
                        "actual": e.data["actual"],
                        "waited_ms": e.data["waited_ms"],
                        "error": e.message,
                    }));
                    done.push(format!(
                        "{}. {} failed: {}",
                        i + 1,
                        Replay::describe(step),
                        e.message
                    ));
                    continue;
                }
                Err(failure) => {
                    return Err(self
                        .stopped(client, with, i + 1, &done, failure, hint, &typed)
                        .await);
                }
            };
            if let Some(dir) = &self.screens {
                match screen(client, with, dir, i + 1).await {
                    Ok(Screen::Kept) => kept += 1,
                    Ok(Screen::Same(without)) => {
                        same += 1;
                        line.push_str(&compared_without(&without));
                    }
                    Ok(Screen::Silent(n, without)) => {
                        same += 1;
                        line.push_str(&format!(
                            " · screen: {} changed, no text",
                            plural(n as u64, "region")
                        ));
                        line.push_str(&compared_without(&without));
                    }
                    Err((failure, hint)) => {
                        return Err(self
                            .stopped(client, with, i + 1, &done, failure, hint, &typed)
                            .await);
                    }
                }
            }
            done.push(line);
            if let Some(probe) = &self.probe {
                probe.look(client, with, i + 1).await;
            }
            if let (Some(watch), Some((times, crashed))) = (&self.watch, replied) {
                watch.look(client, with, i + 1, times, crashed).await;
            }
        }
        let with = &|params| on(&self.steps[last - 1], with(params));
        if !failed.is_empty() {
            let mut all = held.clone();
            all.extend(failed.iter().cloned());
            all.sort_by_key(|a| a["step"].as_u64());
            let lines: Vec<String> = failed
                .iter()
                .map(|f| {
                    format!(
                        "step {} of {total} ({}): {}",
                        f["step"],
                        Replay::describe(&self.steps[f["step"].as_u64().unwrap_or(1) as usize - 1]),
                        f["error"].as_str().unwrap_or_default()
                    )
                })
                .collect();
            let Failure::Rpc(mut error) = refused("") else {
                unreachable!()
            };
            error.code = -32032;
            error.message = format!(
                "{} of {} failed:\n{}",
                failed.len(),
                plural(held.len() as u64 + failed.len() as u64, "assertion"),
                lines.join("\n")
            );
            error.data = json!({
                "assertions": all,
                "hint": format!("Fix the app or the expected values, then replay {} again; every other step ran.", self.file),
            });
            return Err(Failure::Rpc(error));
        }
        if self.write && !healed.is_empty() {
            write_healed(&self.file, &healed)?;
        }
        let devices = cast
            .as_ref()
            .map(|c| format!(" on {}", plural(c.count() as u64, "device")))
            .unwrap_or_default();
        let ran = done.len() as u64;
        let verified = self.steps[self.from - 1..last]
            .iter()
            .filter(|s| s["params"]["action"]["kind"] == "type")
            .count() as u64;
        let asserted = self.steps[self.from - 1..last]
            .iter()
            .filter(|s| {
                s["method"] == "assert"
                    || (s["method"] == "check" && s["params"]["equals"].is_string())
            })
            .count() as u64;
        let ms = started.elapsed().as_millis() as u64;
        let landed = match self.steps[..last]
            .last()
            .filter(|_| last == total)
            .and_then(paths::arrival)
        {
            Some(text) => {
                let screen = client
                    .call("snapshot", with(json!({"elements": true})))
                    .await?;
                let seen = screen["elements"].as_array().map_or(&[][..], Vec::as_slice);
                if let Err(why) = paths::arrived(&self.steps[total - 1], seen) {
                    return Err(self
                        .stopped(
                            client,
                            with,
                            total,
                            &done[..done.len() - 1],
                            refused(&why),
                            None,
                            &typed,
                        )
                        .await);
                }
                Some((
                    text,
                    screen["text"].as_str().unwrap_or_default().to_string(),
                ))
            }
            None => None,
        };
        if json {
            let mut out = json!({"ok": true, "steps": ran, "verified": verified, "ms": ms});
            if asserted > 0 {
                out["asserted"] = json!(asserted);
                out["assertions"] = json!(held);
            }
            if !healed.is_empty() {
                out["healed"] = json!(healed);
                out["written"] = json!(self.write);
            }
            let mut weak = true;
            if let Some((text, _)) = &landed {
                out["arrived"] = json!(text);
                if self.steps[total - 1]["also_before"] == true {
                    out["also_before"] = json!(true);
                } else {
                    weak = false;
                }
            }
            if weak && let Some(r) = last_act {
                out["last_act"] = r;
            }
            if let Some(run) = &self.run {
                out["run"] = json!(run);
            }
            if self.screens.is_some() {
                out["screens"] = json!({"same": same, "kept": kept});
            }
            if let Some(c) = &cast {
                out["devices"] = json!(c.count());
            }
            return Ok(out.to_string());
        }
        let run = self
            .run
            .as_ref()
            .map(|id| format!(" (run {id})"))
            .unwrap_or_default();
        let mut checked = if verified > 0 {
            format!(", {} verified", plural(verified, "typed text"))
        } else {
            String::new()
        };
        if asserted > 0 {
            checked.push_str(&format!(", {} held", plural(asserted, "assertion")));
        }
        if !healed.is_empty() {
            checked.push_str(&format!(", {} healed", plural(healed.len() as u64, "step")));
            checked.push_str(&if self.write {
                format!(" and written to {}", self.file)
            } else {
                format!("; `replay {} --heal --write` saves them there", self.file)
            });
        }
        if self.screens.is_none()
            && let Some((text, screen)) = &landed
        {
            let landed = if self.steps[total - 1]["also_before"] == true {
                format!(
                    "ended on {text:?}, which the screen before the last step showed too, so it is no sign the last step worked"
                )
            } else {
                format!("arrived at {text:?}")
            };
            return Ok(format!(
                "{landed} · {}{devices} in {:.1} s{checked}{run}\n{screen}",
                plural(ran, "step"),
                ms as f64 / 1000.0
            ));
        }
        let mut out = format!(
            "replayed {}{devices} in {:.1} s{checked}{run}\n{}",
            plural(ran, "step"),
            ms as f64 / 1000.0,
            done.join("\n")
        );
        if let Some(dir) = &self.screens {
            let dir = dir.display();
            out.push('\n');
            out.push_str(&match (same, kept) {
                (0, k) => format!(
                    "kept {} in {dir}; a replay with --screens {dir} compares each step's screen with them",
                    plural(k, "screen")
                ),
                (s, 0) => format!("{} matched those in {dir}", plural(s, "screen")),
                (s, k) => format!(
                    "{} matched those in {dir}, and {k} new kept there",
                    plural(s, "screen")
                ),
            });
        }
        if let Some(screen) = screen_now(client, with).await {
            match self.steps[last - 1][crate::scene::WHO].as_str() {
                Some(who) => out.push_str(&format!("\nscreen now ({who}):\n")),
                None => out.push_str("\nscreen now:\n"),
            }
            out.push_str(&screen);
        }
        Ok(out)
    }

    /// The failure of step `n`, with what ran before it, the screen, and how to go on from here. The message is
    /// masked by the daemon and with the secrets this replay typed, because a comparison's text is read here from a
    /// screenshot that may show one (decision D105).
    #[allow(clippy::too_many_arguments)]
    async fn stopped(
        &self,
        client: &mut Client,
        with: &(dyn Fn(Value) -> Value + Sync),
        n: usize,
        done: &[String],
        failure: Failure,
        hint: Option<String>,
        typed: &[String],
    ) -> Failure {
        let total = self.steps.len();
        let step = Replay::describe(&self.steps[n - 1]);
        let mut error = match failure {
            Failure::Rpc(e) => e,
            Failure::Local(m) => match refused(&m) {
                Failure::Rpc(e) => e,
                _ => return Failure::Local(m),
            },
            report @ Failure::Report(_) => return report,
        };
        let landmark = paths::arrival(&self.steps[n - 1]);
        let device = self.steps[n - 1][crate::scene::WHO].as_str().map(|who| {
            (
                who,
                with(json!({}))["device"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
            )
        });
        let on = device
            .as_ref()
            .map(|(_, d)| format!(" on {d}"))
            .unwrap_or_default();
        let mut text = match landmark {
            Some(mark) => format!(
                "the path did not arrive at {mark:?}: step {n} of {total} ({step}) failed{on}: {}",
                error.message
            ),
            None => format!("step {n} of {total} ({step}) failed{on}: {}", error.message),
        };
        for line in done {
            text.push('\n');
            text.push_str(line);
        }
        if let Some(screen) = screen_now(client, with).await {
            text.push_str("\nscreen now:\n");
            text.push_str(&screen);
        }
        let own = if error.code == INTERRUPTED {
            let from = |n| {
                format!(
                    "`phonedriver replay {}{} --from {n}`",
                    self.file,
                    crate::scene::flags(&self.people)
                )
            };
            Some(if n < total {
                format!(
                    "Look at the screen above. If step {n} did not land, run {}; if it did, {}.",
                    from(n),
                    from(n + 1)
                )
            } else {
                format!(
                    "Look at the screen above. If step {n} did not land, run {}; it is the last step.",
                    from(n)
                )
            })
        } else {
            error.data["hint"]
                .as_str()
                .filter(|_| about_the_device(error.code))
                .map(str::to_string)
        };
        let hint = hint.or(own).unwrap_or_else(|| {
            if let Some((who, d)) = &device {
                let rest = if n < total {
                    format!(
                        ", then replay the scene from step {} for the {} left: `phonedriver replay {}{} --from {}`",
                        n + 1,
                        plural((total - n) as u64, "step"),
                        self.file,
                        crate::scene::flags(&self.people),
                        n + 1
                    )
                } else {
                    "; it is the last one".into()
                };
                format!("Do step {n} yourself as {who} on {d}{rest}.")
            } else if landmark.is_some() {
                format!(
                    "Every step before it ran, and nothing was tapped after it. Go on from the screen above; if the app changed, save the path again, or edit the last line of {} to what the screen shows now.",
                    self.file
                )
            } else if n < total {
                format!(
                    "Do step {n} yourself, then replay the same file from step {} for the {} left.",
                    n + 1,
                    plural((total - n) as u64, "step")
                )
            } else {
                format!("Do step {n} yourself; it is the last one.")
            }
        });
        let text = masked(client, &text).await.unwrap_or(text);
        error.message = crate::daemon::secrets::masked_with(&text, typed);
        if let Some(data) = error.data.as_object_mut() {
            data.insert("hint".into(), json!(hint));
            data.insert("step".into(), json!(n));
        }
        Failure::Rpc(error)
    }
}

/// Asks the daemon whether the control a saved step names is still there as it was. A step that names none, or has
/// no evidence saved with it, is left as it is. A control that was renamed in its place comes back as the step with
/// the new control as its target, and what to keep in the file.
async fn heal_step(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    step: &Value,
) -> Result<Option<(Value, Value)>, Failure> {
    let action = &step["params"]["action"];
    let field = match action["kind"].as_str() {
        Some("tap" | "clear") => "target",
        Some("type") => "into",
        _ => return Ok(None),
    };
    let target = &action[field];
    if !target.is_object() || target["point"].is_object() || !step["near"].is_object() {
        return Ok(None);
    }
    let r = client
        .call(
            "heal",
            with(json!({"target": target, "near": step["near"]})),
        )
        .await?;
    if r["status"] != "healed" {
        return Ok(None);
    }
    let mut new = step.clone();
    new["params"]["action"][field] = json!({"ref": r["ref"]});
    let record = json!({"field": field, "target": r["target"], "near": r["near"], "why": r["why"]});
    Ok(Some((new, record)))
}

/// Puts each healed step's new target and evidence in the steps file, leaving every other line as it was.
fn write_healed(file: &str, healed: &[Value]) -> Result<(), Failure> {
    let text = std::fs::read_to_string(file)
        .map_err(|e| Failure::Local(format!("cannot read {file}: {e}")))?;
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let steps: Vec<usize> = (0..lines.len())
        .filter(|&i| !lines[i].trim().is_empty())
        .collect();
    for h in healed {
        let line = steps[h["step"].as_u64().unwrap_or(0) as usize];
        let mut step: Value = serde_json::from_str(&lines[line]).map_err(|e| {
            Failure::Local(format!("line {} of {file} is not a step: {e}", line + 1))
        })?;
        let field = h["field"].as_str().unwrap_or("target");
        step["params"]["action"][field] = h["target"].clone();
        step["near"] = h["near"].clone();
        lines[line] = step.to_string();
    }
    let mut out = lines.join("\n");
    if text.ends_with('\n') {
        out.push('\n');
    }
    std::fs::write(file, out).map_err(|e| Failure::Local(format!("cannot write {file}: {e}")))
}

fn is_assertion(step: &Value) -> bool {
    step["method"] == "assert"
        || (step["method"] == "check" && step["params"]["equals"].is_string())
}

/// Observed on the API 37 emulator, about one replay in seven: a step's screenshot caught a switch's thumb halfway
/// across (read as "q•") or the app's window still black after a restart, and the same screen matched a moment later.
/// So a screen that differs is looked at again, every `LOOK_AGAIN`, until it has stayed the same for `STILL_FOR` or
/// `LOOK_FOR` has passed, and one about to be kept must first stay the same for `KEEP_STILL`.
///
/// Observed on the API 37 emulator: a tapped button stays shaded for about 1 s, past the end of the tap's settle, and
/// two looks 250 ms apart can both show it.
///
/// Observed on GitHub's Linux runner (2026-11-24, run 45499616335): with `STILL_FOR` at 1.5 s a step failed on the
/// 0.2% of the screen that is the switch it had tapped, the tree said the switch was on, and the picture taken
/// after the failure matched the kept one. The app's log of that replay has `Davey! duration=2370ms` (and 2584 ms
/// in the replay before it): the app drew nothing for longer than the wait, so its last picture was one from
/// before the change.
const LOOK_AGAIN: std::time::Duration = std::time::Duration::from_millis(250);
const STILL_FOR: std::time::Duration = std::time::Duration::from_secs(3);
const LOOK_FOR: std::time::Duration = std::time::Duration::from_secs(5);
const KEEP_STILL: std::time::Duration = std::time::Duration::from_millis(1500);

/// Compares the screen after step `n` with the screenshot `dir` keeps for it, or keeps it there when there is none.
/// The keyboard, the toasts and a heads-up notification either of the two shows are left out of both (decisions D739
/// and D745), and each caret is painted over where it is (D854). A failure comes with the hint for it.
async fn screen(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    dir: &std::path::Path,
    n: usize,
) -> Result<Screen, (Failure, Option<String>)> {
    let path = dir.join(format!("{n:02}.png"));
    let local = |m: String| (refused(&m), None);
    let kept = match std::fs::read(&path) {
        Ok(kept) => Some(kept),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(local(format!("cannot read {}: {e}", path.display()))),
    };
    let recorded = kept
        .as_deref()
        .map(crate::compare::transient_of)
        .unwrap_or_default();
    let mut first = shoot(client, with, kept.is_none() || !recorded.is_empty()).await?;
    let (bar, strip) = (first.bar, first.strip);
    let still = |a: &Shot, b: &Shot| {
        let skip = left_out(&a.transient, &b.transient, strip);
        let (first, second) =
            crate::compare::without_carets(&a.png, &a.transient, &b.png, &b.transient);
        crate::compare::still_without(&first, &second, bar, &skip)
            .map_err(|e| local(format!("its screen cannot be compared with itself: {e}")))
    };
    let Some(kept) = kept else {
        let (before, first) = at_rest(first, &mut Phone { client, with }, still).await?;
        // A toast on both of two equal pictures was up when the first one's areas were asked for.
        let mut passing = before.transient;
        passing.retain(|t| !a_caret(t));
        let areas = both(&passing, &first.transient);
        std::fs::create_dir_all(dir)
            .and_then(|()| {
                std::fs::write(&path, crate::compare::with_transient(&first.png, &areas))
            })
            .map_err(|e| local(format!("cannot keep {}: {e}", path.display())))?;
        return Ok(Screen::Kept);
    };
    let compare = |now: &Shot| {
        let skip = left_out(&recorded, &now.transient, strip);
        let (was, is) = crate::compare::without_carets(&kept, &recorded, &now.png, &now.transient);
        crate::compare::compare_without(&was, &is, bar, &skip).map_err(|e| {
            local(format!(
                "its screen cannot be compared with {}: {e}",
                path.display()
            ))
        })
    };
    // Asking what is passing costs a tree read and a `dumpsys`, so a screen that matches without it is not asked.
    if !first.asked {
        let skip = left_out(&recorded, &[], strip);
        let same = crate::compare::still_without(&kept, &first.png, bar, &skip).unwrap_or(false);
        if !same {
            first = shoot(client, with, true).await?;
        }
    }
    let shown = path.with_extension("now.png");
    let looked = look(first, &mut Phone { client, with }, compare, still).await?;
    let (report, now) = match looked {
        Looked::Different(report, now) => (report, now),
        Looked::Same(now) => {
            let _ = std::fs::remove_file(&shown);
            return Ok(Screen::Same(named(&recorded, &now.transient)));
        }
        Looked::Silent(now, regions) => {
            let _ = std::fs::remove_file(&shown);
            return Ok(Screen::Silent(regions, named(&recorded, &now.transient)));
        }
    };
    let without = named(&recorded, &now.transient);
    let blind = match report.unread {
        Some(_) => "Where text cannot be read, any change of pixels stops the replay. ",
        None => "",
    };
    let hint = match std::fs::write(
        &shown,
        crate::compare::with_transient(&now.png, &now.transient),
    ) {
        Ok(()) => format!(
            "The screen it showed is in {}. If that one is right, put it in place of {}.",
            shown.display(),
            path.display()
        ),
        Err(_) => format!(
            "If the new screen is right, delete {} and replay again to keep it.",
            path.display()
        ),
    };
    Err((
        refused(&format!(
            "its screen is not the one in {}{}\n{}",
            path.display(),
            compared_without(&without),
            crate::compare::render(&report)
        )),
        Some(format!("{blind}{hint}")),
    ))
}

/// The areas of both pictures, and the strip the system draws along the bottom of the one on the phone.
fn left_out(
    a: &[Transient],
    b: &[Transient],
    strip: Option<usize>,
) -> Vec<phonedriver_core::geometry::Rect> {
    let rect = |x, y, w, h| phonedriver_core::geometry::Rect { x, y, w, h };
    a.iter()
        .chain(b)
        .filter(|t| !a_caret(t))
        .map(|t| rect(t.x, t.y, t.w, t.h))
        .chain(strip.map(|end| rect(0.0, end as f32, f32::MAX, f32::MAX)))
        .collect()
}

/// A caret is painted over in the picture that has it ([`crate::compare::without_carets`]), not left out of both.
fn a_caret(t: &Transient) -> bool {
    [crate::compare::CARET, crate::compare::EMPTY_FIELD].contains(&t.kind.as_str())
}

fn both(a: &[Transient], b: &[Transient]) -> Vec<Transient> {
    let mut out = a.to_vec();
    out.extend(b.iter().filter(|t| !a.contains(t)).cloned());
    out
}

/// What was left out of a comparison, by kind. A keyboard only one of the two screens had is said, because what it
/// covers on that one was compared with nothing.
fn named(kept: &[Transient], now: &[Transient]) -> Vec<String> {
    let has = |areas: &[Transient], kind: &str| areas.iter().any(|t| t.kind == kind);
    let mut out = Vec::new();
    match (has(kept, "keyboard"), has(now, "keyboard")) {
        (true, true) => out.push("keyboard".to_string()),
        (true, false) => out.push("keyboard (only on the kept screen)".to_string()),
        (false, true) => out.push("keyboard (only on this screen)".to_string()),
        (false, false) => {}
    }
    for kind in ["toast", "notification"] {
        if has(kept, kind) || has(now, kind) {
            out.push(kind.to_string());
        }
    }
    if kept.iter().chain(now).any(a_caret) {
        out.push("caret".to_string());
    }
    out
}

fn compared_without(names: &[String]) -> String {
    match names {
        [] => String::new(),
        names => format!(" · screen compared without: {}", names.join(", ")),
    }
}

/// What a screen came to after it was looked at until it matched the kept one or stayed different.
enum Looked<S> {
    Same(S),
    Silent(S, usize),
    Different(crate::compare::Report, S),
}

/// Where the next picture of the screen comes from: the phone, or a test's list.
#[async_trait::async_trait]
trait Shots<S, E> {
    async fn next(&mut self) -> Result<S, E>;
}

struct Phone<'a> {
    client: &'a mut Client,
    with: &'a (dyn Fn(Value) -> Value + Sync),
}

#[async_trait::async_trait]
impl Shots<Shot, (Failure, Option<String>)> for Phone<'_> {
    async fn next(&mut self) -> Result<Shot, (Failure, Option<String>)> {
        shoot(self.client, self.with, true).await
    }
}

/// Looks every `LOOK_AGAIN` until a screen about to be kept has stayed the same for `KEEP_STILL`, or `LOOK_FOR` has
/// passed, and gives the first look of that run and the last one.
async fn at_rest<S: Send, E>(
    first: S,
    shots: &mut (dyn Shots<S, E> + Send),
    still: impl Fn(&S, &S) -> Result<bool, E>,
) -> Result<(S, S), E> {
    let started = tokio::time::Instant::now();
    let (mut anchor, mut since) = (first, started);
    loop {
        tokio::time::sleep(LOOK_AGAIN).await;
        let next = shots.next().await?;
        let same = still(&anchor, &next)?;
        if (same && since.elapsed() >= KEEP_STILL) || started.elapsed() >= LOOK_FOR {
            return Ok((anchor, next));
        }
        if !same {
            (anchor, since) = (next, tokio::time::Instant::now());
        }
    }
}

/// Looks at the screen again, every `LOOK_AGAIN`, while it differs from the kept one and is still changing.
async fn look<S: Send, E>(
    mut now: S,
    shots: &mut (dyn Shots<S, E> + Send),
    compare: impl Fn(&S) -> Result<crate::compare::Report, E>,
    still: impl Fn(&S, &S) -> Result<bool, E>,
) -> Result<Looked<S>, E> {
    let started = tokio::time::Instant::now();
    loop {
        let report = compare(&now)?;
        if report.regions.is_empty() {
            return Ok(Looked::Same(now));
        }
        let silent = report.text.is_empty() && report.unread.is_none();
        let still_since = tokio::time::Instant::now();
        loop {
            if still_since.elapsed() >= STILL_FOR || started.elapsed() >= LOOK_FOR {
                return Ok(match silent {
                    true => Looked::Silent(now, report.regions.len()),
                    false => Looked::Different(report, now),
                });
            }
            tokio::time::sleep(LOOK_AGAIN).await;
            let next = shots.next().await?;
            if !still(&now, &next)? {
                now = next;
                break;
            }
        }
    }
}

struct Shot {
    png: Vec<u8>,
    /// The rows the status bar covers.
    bar: f32,
    /// The row at which a strip the system draws along the bottom begins.
    strip: Option<usize>,
    /// Whether the keyboard and toasts were asked for.
    asked: bool,
    transient: Vec<Transient>,
}

async fn shoot(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    transient: bool,
) -> Result<Shot, (Failure, Option<String>)> {
    let result = client
        .call(
            "screenshot",
            with(json!({"marks": false, "inline": true, "transient": transient})),
        )
        .await
        .map_err(|f| (f, None))?;
    let shot: ScreenshotResult = decode(&result).map_err(|f| (f, None))?;
    let png = base64::engine::general_purpose::STANDARD
        .decode(shot.data_b64.unwrap_or_default())
        .map_err(|e| {
            (
                Failure::Local(format!("the daemon sent bad image data: {e}")),
                None,
            )
        })?;
    Ok(Shot {
        png,
        bar: shot.status_bar.unwrap_or(0) as f32,
        strip: shot.system_strip.map(|end| end as usize),
        asked: transient,
        transient: shot.transient,
    })
}

fn unexpected_exit(step: &Value, reply: &Value) -> Option<String> {
    if step["method"] != "shell" {
        return None;
    }
    let expected = match step.get("expect_exit") {
        None => 0,
        Some(Value::Null) => return None,
        Some(n) => match n.as_i64() {
            Some(n) => n,
            None => {
                return Some("the step's expect_exit is neither a whole number nor null".into());
            }
        },
    };
    if reply["timed_out"] == true {
        return Some("it ran past its time limit and was stopped".into());
    }
    let exit = reply["exit"].as_i64()?;
    (exit != expected).then(|| format!("it exited {exit}; the step expects {expected}"))
}

/// `Error::Interrupted`: the step may or may not have landed.
const INTERRUPTED: i32 = -32033;

/// A refusal about the device rather than the step (another session holds it, another daemon drives it, it is gone,
/// or the daemon failed partway): doing the step by hand would meet the same refusal, so its own hint stands.
pub(crate) fn about_the_device(code: i32) -> bool {
    matches!(code, -32003 | -32004 | -32021 | -32026)
}

fn refused(detail: &str) -> Failure {
    Failure::Rpc(
        phonedriver_core::error::Error::Refused {
            detail: detail.to_string(),
        }
        .into(),
    )
}

async fn screen_now(client: &mut Client, with: &(dyn Fn(Value) -> Value + Sync)) -> Option<String> {
    let reply = client.call("snapshot", with(json!({}))).await.ok()?;
    reply["text"].as_str().map(str::to_string)
}

/// `record`: where a started recording goes, or the finished file with its length, size and steps file.
pub(crate) fn show_record(result: &Value) -> String {
    let path = result["path"].as_str().unwrap_or_default();
    let Some(ms) = result["ms"].as_u64() else {
        return format!("recording the screen to {path}; `phonedriver record stop` ends it");
    };
    let bytes = result["bytes"].as_u64().unwrap_or(0);
    let size = if bytes >= 1_000_000 {
        format!("{:.1} MB", bytes as f64 / 1e6)
    } else {
        format!("{} kB", bytes.div_ceil(1000))
    };
    let mut out = format!(
        "{path}\n{:.1} s, {}x{}, {} frames, {size}",
        ms as f64 / 1000.0,
        result["width"],
        result["height"],
        result["frames"],
    );
    if let Some(steps) = result["steps_path"].as_str() {
        out.push_str(&format!(
            "\nsteps: {} with their times in {steps}",
            result["steps"]
        ));
    }
    if let Some(why) = result["early"].as_str() {
        out.push_str(&format!("\nended early: {why}"));
    }
    out
}

/// `logs`: the crash first, then how many earlier lines were left out, then the lines.
pub(crate) fn show_logs(result: &Value, seconds: u64) -> String {
    let app = result["app"].as_str().unwrap_or_default();
    let output = result["output"].as_str().unwrap_or_default();
    let mut out = Vec::new();
    if let Some(crash) = result["crash"].as_str() {
        out.push(format!("crashed: {crash}"));
    }
    match result["omitted"].as_u64() {
        Some(n) if n > 0 => out.push(format!(
            "… {n} earlier lines (narrow them with grep, or set head to 0 for all)"
        )),
        _ => {}
    }
    if !output.is_empty() {
        out.push(output.to_string());
    }
    if out.is_empty() {
        return format!("no log lines from {app} in the last {seconds} s");
    }
    out.join("\n")
}

/// `logs --net`: how many earlier requests were left out, then a line each, newest last.
pub(crate) fn show_requests(result: &Value, failed: bool) -> String {
    let lines: Vec<&str> = result["requests"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if lines.is_empty() {
        let what = if failed {
            "no request failed"
        } else {
            "no requests were seen"
        };
        return format!(
            "{what} in this session; requests are seen from a page in Chrome or in a debug build's web view (Android), and from an app launched with `launch <app> --net` (iOS Simulator, an iPhone on the cable)"
        );
    }
    let mut out = Vec::new();
    if let Some(n) = result["omitted"].as_u64().filter(|n| *n > 0) {
        out.push(format!("… {n} earlier requests (set head to 0 for all)"));
    }
    out.extend(lines.iter().map(|l| l.to_string()));
    if result["paths_left_out"] == true {
        out.push(crate::ghost::PATHS_NOTE.to_string());
    }
    out.join("\n")
}

/// `notifications`: a line each, newest first, and how many more there are.
pub(crate) fn show_notifications(result: &Value) -> String {
    let mut lines: Vec<String> = result["lines"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| l.as_str().map(String::from))
        .collect();
    if lines.is_empty() {
        return "no notifications".into();
    }
    match result["more"].as_u64() {
        Some(more) if more > 0 => lines.push(format!("and {more} older: raise `--limit`")),
        _ => {}
    }
    lines.join("\n")
}

/// `network`: one line for each network, then private DNS and always-on VPN, then the fields the platform did not give.
pub(crate) fn show_network(result: &Value) -> String {
    let list = |v: &Value| {
        v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str())
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default()
    };
    let networks = result["networks"].as_array().cloned().unwrap_or_default();
    let mut out = Vec::new();
    if networks.is_empty() {
        out.push("no network is up".to_string());
    }
    for n in &networks {
        let mut line = format!(
            "{} {}{}",
            n["id"],
            list(&n["transports"]).replace(',', "+"),
            if n["default"] == true {
                " (default)"
            } else {
                ""
            }
        );
        if let Some(owner) = n["owner"].as_str() {
            line.push_str(&format!(" of {owner}"));
        }
        if let Some(interface) = n["interface"].as_str() {
            line.push_str(&format!(" on {interface}"));
        }
        if n["uids"].as_array().is_some_and(|u| !u.is_empty()) {
            line.push_str(&format!(" for uids {}", list(&n["uids"])));
        }
        if let Some(under) = n["underlying"].as_array().filter(|u| !u.is_empty()) {
            let ids: Vec<String> = under.iter().map(|u| u.to_string()).collect();
            line.push_str(&format!(" over {}", ids.join(",")));
        }
        match list(&n["dns"]).as_str() {
            "" => line.push_str(" · dns not given"),
            dns => line.push_str(&format!(" · dns {dns}")),
        }
        out.push(line);
    }
    let missing: Vec<&str> = result["missing"]
        .as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
        .unwrap_or_default();
    let given = |field: &str, text: String| (!missing.contains(&field)).then_some(text);
    let lines = [
        given(
            "private DNS",
            format!(
                "private dns {}",
                result["private_dns"].as_str().unwrap_or("?")
            ),
        ),
        given(
            "always-on VPN app",
            format!(
                "always-on vpn {}",
                result["always_on_vpn"].as_str().unwrap_or("none")
            ),
        ),
        given(
            "always-on VPN lockdown",
            format!(
                "lockdown {}",
                if result["lockdown"] == true {
                    "on"
                } else {
                    "off"
                }
            ),
        ),
    ];
    out.extend(lines.into_iter().flatten());
    if !missing.is_empty() {
        out.push(format!("not given: {}", missing.join(", ")));
    }
    out.join("\n")
}

/// `page`: the title and address, then the page's lines, then what was left out and how to get it.
pub(crate) fn show_page(result: &Value, grep: Option<&str>) -> String {
    let text = result["text"].as_str().unwrap_or_default();
    let mut out = format!(
        "page \"{}\" {}",
        result["title"].as_str().unwrap_or_default(),
        result["url"].as_str().unwrap_or_default()
    );
    match (text.is_empty(), grep) {
        (true, Some(words)) => out.push_str(&format!("\nno line of the page has \"{words}\"")),
        (true, None) => out.push_str("\nthe page has no text"),
        (false, _) => {
            out.push('\n');
            out.push_str(text);
        }
    }
    let left = result["omitted_lines"].as_u64().unwrap_or(0);
    let chars = result["omitted_chars"].as_u64().unwrap_or(0);
    if chars > 0 {
        let what = match left {
            0 => format!("{chars} more characters of this line"),
            1 => format!("1 more line ({chars} characters)"),
            n => format!("{n} more lines ({chars} characters)"),
        };
        out.push_str(&format!(
            "\n… {what}\nhint: `--grep words` keeps only the lines with them, `--all` prints everything"
        ));
    }
    out
}

/// `setting`: the matching lines of a search, `key = value` for a read, `ok key = value` and the screen change for
/// a write, or the action line of an opened screen.
pub(crate) fn show_setting(result: &Value, asked: &str, json: bool) -> Result<String, Failure> {
    if json {
        return Ok(result.to_string());
    }
    if let Some(lines) = result["lines"].as_array() {
        let mut out: Vec<String> = lines
            .iter()
            .filter_map(|l| l.as_str().map(String::from))
            .collect();
        if out.is_empty() {
            return Ok(format!(
                "no setting matches {asked:?}; try one other word, or `shell`"
            ));
        }
        match result["more"].as_u64() {
            Some(n) if n > 0 => out.push(format!("… {n} more; add a word to narrow")),
            _ => {}
        }
        return Ok(out.join("\n"));
    }
    let was = |key: &str| match result["was"].as_str().or(result["was"][key].as_str()) {
        Some(before) => format!(" (was {before})"),
        None => String::new(),
    };
    let mut out = if let Some(lines) = result["restored"].as_array() {
        if lines.is_empty() {
            return Ok("nothing to restore: no setting phonedriver changed on this device is still changed".into());
        }
        lines
            .iter()
            .map(|l| {
                let text = |name: &str| l[name].as_str().unwrap_or_default();
                let (key, value, before) = (text("key"), text("value"), text("was"));
                match text("state") {
                    "restored" => format!("ok {key} = {value} (was {})", text("from")),
                    "already" => format!("{key} = {value} already"),
                    "kept" => format!(
                        "kept {key} = {value}: someone changed it since phonedriver did (before that: {before})"
                    ),
                    "needs_force" => format!(
                        "kept {key} = {value}: its user must confirm this setting; `--force` writes {before} when they asked for that"
                    ),
                    _ => format!("NOT restored {key} = {value} (before: {before}): {}", text("why")),
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    } else if let Some(values) = result["values"].as_object() {
        values
            .iter()
            .map(|(k, v)| format!("ok {k} = {}{}", v.as_str().unwrap_or_default(), was(k)))
            .collect::<Vec<_>>()
            .join("\n")
    } else if let Some(key) = result["key"].as_str() {
        let value = result["value"].as_str().unwrap_or_default();
        if result.get("action").is_none() {
            return Ok(match result["hint"].as_str() {
                Some(hint) => format!("{key} = {value}\nnote: {hint}"),
                None => format!("{key} = {value}"),
            });
        }
        format!("ok {key} = {value}{}", was(key))
    } else {
        return show_action(result, false);
    };
    let Some(action) = result.get("action") else {
        return Ok(out);
    };
    if action["changed"] == true {
        let seen = show_action(action, false)?;
        let seen = seen
            .strip_prefix("ok set")
            .or(seen.strip_prefix("ok restored"))
            .unwrap_or(&seen);
        out.push_str("\nscreen: ");
        out.push_str(seen.trim_start_matches(" · "));
    }
    Ok(out)
}

fn order_texts(list: &Value) -> Vec<String> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|o| o.as_str().map(str::to_string))
        .collect()
}

/// Writes the orders in force when a run is saved (the session's, then the save's own `--expect`) onto each action
/// step, so a replay meets the same interruptions the same way (decision D152).
fn keep_orders(steps: &mut [Value], session: &Value, own: &[String]) -> Result<(), String> {
    use phonedriver_core::orders::{Order, merged};
    let held = Order::parse_all(&order_texts(session))?;
    let all = merged(&held, &Order::parse_all(own)?);
    if all.is_empty() {
        return Ok(());
    }
    for step in steps.iter_mut().filter(|s| s["method"] == "act") {
        let own = Order::parse_all(&order_texts(&step["expect"]))?;
        let all: Vec<String> = merged(&own, &all).iter().map(ToString::to_string).collect();
        step["expect"] = json!(all);
    }
    Ok(())
}

/// A replayed step's saved orders go before the call's own, as a session's go before a call's.
fn add_saved_orders(params: &mut Value, saved: &Value) -> Result<(), String> {
    use phonedriver_core::orders::{Order, merged};
    if saved.as_array().is_none_or(Vec::is_empty) {
        return Ok(());
    }
    let kept = Order::parse_all(&order_texts(saved))
        .map_err(|why| format!("a step's saved orders are not valid: {why}"))?;
    let call = Order::parse_all(&order_texts(&params["expect"]))?;
    let all: Vec<String> = merged(&kept, &call)
        .iter()
        .map(ToString::to_string)
        .collect();
    params["expect"] = json!(all);
    Ok(())
}

fn show_orders(reply: &Value, cleared: bool, set: bool) -> String {
    let orders: Vec<&str> = reply["orders"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let body = orders.join("\n");
    match (cleared, set, orders.is_empty()) {
        (true, ..) => "ok standing orders cleared".to_string(),
        (_, true, _) => format!("ok standing orders set ({})\n{body}", orders.len()),
        (_, _, true) => "no standing orders".to_string(),
        _ => body,
    }
}

/// ` · animating: @e12` for what kept moving by itself while the action settled, or nothing (D154). A region no
/// element holds is `the 281x216 region at 17,706`: size, then where its corner is.
fn animating_words(animating: &[crate::wire::Animating]) -> String {
    if animating.is_empty() {
        return String::new();
    }
    let named: Vec<String> = animating
        .iter()
        .map(|a| match a.r#ref {
            Some(r) => format!("@{r}"),
            None => format!(
                "the {}x{} region at {},{}",
                a.region.w.round(),
                a.region.h.round(),
                a.region.x.round(),
                a.region.y.round()
            ),
        })
        .collect();
    format!(" · animating: {}", named.join(", "))
}

/// A reply's requests, each as `net <method> <path> <status> in <time>` (decision D214).
fn net_lines(result: &Value) -> Vec<String> {
    result["net"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|line| format!("net {line}"))
        .collect()
}

/// A reply's `perf` line: what the action cost the app, printed only when it was notable (decision D445).
fn perf_lines(result: &Value) -> Vec<String> {
    let perf = &result["perf"];
    let Some(line) = perf["line"].as_str().filter(|l| !l.is_empty()) else {
        return Vec::new();
    };
    if perf["notable"] == true {
        vec![format!("perf {line}")]
    } else {
        Vec::new()
    }
}

/// `phonedriver routes`: the links and entry points, or what the fuzzer found (decisions D456, D457).
fn counted(n: u64, thing: &str) -> String {
    if n == 1 {
        format!("1 {thing}")
    } else {
        format!("{n} {thing}s")
    }
}

pub(crate) fn show_routes(result: &Value) -> String {
    let app = result["app"].as_str().unwrap_or_default();
    if let Some(crashes) = result["crashes"].as_array() {
        let n = crashes.len();
        let unsent = match result["unsent"].as_u64() {
            Some(n) if n > 0 => format!(" ({n} more this device cannot send)"),
            _ => String::new(),
        };
        let mut head = format!(
            "routes {app} fuzzed {} with {} inputs{unsent} in {} s: {}",
            counted(result["links"].as_u64().unwrap_or(0), "link"),
            result["inputs"],
            result["seconds"],
            match n {
                0 => "no crash".to_string(),
                1 => "1 crash".to_string(),
                n => format!("{n} crashes"),
            }
        );
        if result["cut"] == true {
            head.push_str(" (stopped at the most inputs one run sends)");
        }
        let mut out = vec![head];
        out.extend(crashes.iter().filter_map(Value::as_str).map(str::to_string));
        return out.join("\n");
    }
    let links = result["links"].as_array().cloned().unwrap_or_default();
    let entries = result["entries"].as_array().cloned().unwrap_or_default();
    let mut out = vec![format!(
        "routes {app}: {}, {}",
        counted(links.len() as u64, "link"),
        counted(entries.len() as u64, "entry point")
    )];
    for l in &links {
        out.push(format!(
            "link {}  {}",
            l["address"].as_str().unwrap_or_default(),
            l["activity"].as_str().unwrap_or_default()
        ));
    }
    for e in &entries {
        let answers: Vec<&str> = e["answers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        out.push(format!(
            "entry {} {} answers {}",
            e["kind"].as_str().unwrap_or_default(),
            e["name"].as_str().unwrap_or_default(),
            answers.join(", ")
        ));
    }
    out.join("\n")
}

/// `phonedriver drain`: the counters kept, or what the app cost (decision D450).
pub(crate) fn show_drain(result: &Value) -> String {
    if result["begun"] == true {
        let held = match result["wake_locks"].as_u64() {
            Some(n) => format!("uid {}, {n} wake locks held now", result["uid"]),
            None => match result["pid"].as_u64() {
                Some(pid) => format!("process {pid}"),
                None => "not running now".to_string(),
            },
        };
        return format!(
            "drain {} baseline kept ({held})",
            result["app"].as_str().unwrap_or_default()
        );
    }
    format!("drain {}", result["line"].as_str().unwrap_or_default())
}

/// `phonedriver storage`: the baseline taken, or what changed since it (decision D453).
pub(crate) fn show_storage(result: &Value) -> String {
    let app = result["app"].as_str().unwrap_or_default();
    let mut unread = String::new();
    if let Some(dbs) = result["unread_databases"]
        .as_array()
        .filter(|d| !d.is_empty())
    {
        let names: Vec<&str> = dbs.iter().filter_map(Value::as_str).collect();
        unread = format!(
            "\nno sqlite3 on this device, so its tables are not read: {} (file sizes only)",
            names.join(", ")
        );
    }
    if result["begun"] == true {
        return format!(
            "storage {app} baseline kept: {} preference entries, {} files, {} tables{unread}",
            result["preferences"], result["files"], result["tables"]
        );
    }
    let changes: Vec<&str> = result["changes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if changes.is_empty() {
        return format!("storage {app} no change since the baseline{unread}");
    }
    format!(
        "storage {app} {} changes since the baseline\n{}{unread}",
        changes.len(),
        changes.join("\n")
    )
}

/// `phonedriver perf`: what the session's measured actions cost, the notable ones named (decision D446).
pub(crate) fn show_perf(result: &Value) -> String {
    let measured = result["measured"].as_u64().unwrap_or(0);
    let unread = result["unmeasured"].as_u64().unwrap_or(0);
    let notable = result["notable"].as_array().cloned().unwrap_or_default();
    if measured == 0 {
        let unread = match unread {
            0 => String::new(),
            n => format!(" ({n} could not be read)"),
        };
        return format!(
            "perf no action measured yet{unread}: run them with `--expect perf`, or set `phonedriver expect perf` for the session"
        );
    }
    let mut head = format!(
        "perf {} measured, {} notable",
        plural(measured, "action"),
        notable.len()
    );
    if unread > 0 {
        head.push_str(&format!(", {unread} could not be read"));
    }
    let mut out = vec![head];
    for n in &notable {
        out.push(format!(
            "  step {} {}: {}",
            n["step"],
            n["did"].as_str().unwrap_or_default(),
            n["line"].as_str().unwrap_or_default()
        ));
    }
    let mut tail = Vec::new();
    if let (Some(a), Some(b)) = (
        result["mem_first_mb"].as_u64(),
        result["mem_last_mb"].as_u64(),
    ) {
        tail.push(format!("memory {a} to {b} MB over the session"));
    }
    if let Some(w) = result["worst_ms"].as_u64() {
        tail.push(format!(
            "worst frame {w} ms (step {})",
            result["worst_step"]
        ));
    }
    if !tail.is_empty() {
        out.push(tail.join(", "));
    }
    if let Some(why) = result["frames_unread"].as_str() {
        out.push(format!("frame times: {why}"));
    }
    out.join("\n")
}

pub(crate) fn show_action(result: &Value, json: bool) -> Result<String, Failure> {
    if json {
        return Ok(result.to_string());
    }
    let r: ActionResult = decode(result)?;
    let unconfirmed =
        r.verified == Some(false) && r.summary.starts_with(crate::wire::NOT_CONFIRMED);
    let mut head = if unconfirmed {
        r.summary.clone()
    } else {
        format!("ok {}", r.summary)
    };
    match (&r.verified, &r.unverified) {
        _ if unconfirmed => {}
        (Some(true), _) => head.push_str(" · verified"),
        (Some(false), Some(u)) => head.push_str(&format!(" · NOT verified: {}", u.shows)),
        (Some(false), None) => head.push_str(" · NOT verified"),
        _ => {}
    }
    if r.settle_ms > 0 || r.settled {
        if !r.settled {
            // Benchmark passes p6 and p7 (2026-11-10, a slow emulator): 17 launches answered "not settled after", and
            // agents followed most of them with a snapshot or a screenshot to check lines that were already current.
            head.push_str(&format!(
                " · still animating after {}ms, read as it is now",
                r.settle_ms
            ));
            if let Some(b) = r.observation.still_changing {
                head.push_str(&format!(
                    " (still changing at {},{} {}x{})",
                    b.x.round(),
                    b.y.round(),
                    b.w.round(),
                    b.h.round()
                ));
            }
            if let Some(phonedriver_core::nochange::NoChange::Behind { ms }) = r.nochange {
                head.push_str(&format!("; {}", phonedriver_core::nochange::behind(ms)));
            }
        } else if let Some(why) = &r.nochange {
            head.push_str(&format!(" · {}", why.words(&r.summary)));
        } else if !r.changed {
            head.push_str(&format!(" · no change after {}ms", r.settle_ms));
        } else if r.observation.kind == Kind::Full {
            head.push_str(" · new screen");
        } else if r.observation.text.is_empty() && r.verified.is_none() {
            head.push_str(if r.observation.empty {
                " · the screen changed"
            } else {
                " · no element changed"
            });
        }
    }
    if r.observation.loading && r.observation.kind != Kind::Full {
        head.push_str(" · still loading");
    }
    head.push_str(&animating_words(&r.animating));
    if r.moving {
        head.push_str(" · the screen was already changing when the tap began");
    }
    if r.woke {
        head.push_str(" · woke the screen first");
    }
    if r.unlocked {
        head.push_str(" · swiped the lock screen away first");
    }
    let mut out = head;
    let net = net_lines(result);
    for line in net.iter().chain(&perf_lines(result)) {
        out.push('\n');
        out.push_str(line);
    }
    for row in &r.rows {
        out.push_str("\n  ");
        out.push_str(row);
    }
    if !r.observation.text.is_empty() {
        out.push('\n');
        if !r.rows.is_empty() {
            out.push_str(if r.observation.kind == Kind::Full {
                "screen now:\n"
            } else {
                "screen now, against what you last saw:\n"
            });
        }
        out.push_str(&r.observation.text);
    }
    if let Some(crash) = &r.crashed {
        out.push('\n');
        let device = r.observation.header.device.as_ref();
        let simulator = device.is_some_and(|d| d.id.starts_with("sim:"));
        out.push_str(&fault_lines(crash, simulator));
    }
    if r.observation.empty {
        if let Some(u) = &r.unverified {
            out.push_str("\nhint: ");
            out.push_str(&u.hint);
        }
        out.push('\n');
        out.push_str(EMPTY_SCREEN);
        return Ok(out);
    }
    if let Some(u) = &r.untouched {
        out.push_str(&format!("\nhint: none of the last {} taps changed anything, so the Simulator may not be delivering touches: run `phonedriver doctor --device {}` to check", u.taps, u.device));
    } else if let Some(n) = r.unchanged_repeats {
        out.push_str(&format!("\nhint: this changed nothing {n} times in a row, so do not repeat it: `phonedriver screenshot` shows the screen, or act on another target; a person can run `phonedriver why`"));
    } else if let Some(why) = &r.nochange {
        if let Some(hint) = why.hint().filter(|_| r.settled) {
            out.push_str("\nhint: ");
            out.push_str(&hint);
        }
    } else if r.settled
        && !r.changed
        && matches!(r.summary.as_str(), "pressed landscape" | "pressed portrait")
    {
        out.push_str("\nhint: the screen did not turn: it was already that way, or the app in front supports one orientation only (an iPhone's home screen, most launchers)");
    } else if r.settled && !r.changed && r.summary == "pressed lock" {
        out.push_str("\nhint: a locked screen shows nothing to read: the next action wakes it, and `phonedriver screenshot` shows the picture");
    } else if r.settled && !r.changed && !r.animating.is_empty() {
        out.push_str("\nhint: nothing changed outside what keeps moving, and a change inside it is not watched: `phonedriver screenshot` shows the picture");
    } else if r.settled
        && !r.changed
        && net.is_empty()
        && (r.summary.starts_with("tapped") || r.summary.starts_with("long-pressed"))
    {
        out.push_str("\nhint: nothing changed; the tap may have missed, or changed only what the element list does not show (a web checkbox): `phonedriver screenshot` shows the picture");
    } else if r.settled
        && !r.changed
        && net.is_empty()
        && !matches!(
            r.summary.as_str(),
            "screen settled" | "keyboard already hidden"
        )
    {
        out.push_str(
            "\nhint: nothing changed on screen: `phonedriver screenshot` shows the picture",
        );
    }
    if let Some(u) = &r.unverified {
        out.push_str("\nhint: ");
        out.push_str(&u.hint);
    }
    Ok(out)
}

async fn save_fixture_files(
    client: &mut Client,
    common: &Value,
    obs: &Observation,
    name: &str,
    dir: Option<PathBuf>,
) -> Result<(), Failure> {
    let id = obs
        .header
        .device
        .as_ref()
        .map(|d| d.id.clone())
        .unwrap_or_default();
    let platform = match id.split(':').next() {
        Some("android") => "android",
        _ => "ios",
    };
    let dir = dir.unwrap_or_else(|| PathBuf::from("crates/core/tests/fixtures").join(platform));
    let tree = obs
        .capture
        .as_deref()
        .ok_or_else(|| Failure::Local("this device cannot capture its tree".into()))?;
    std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::write(dir.join(format!("{name}.json")), tree))
        .map_err(|e| Failure::Local(format!("cannot write the fixture: {e}")))?;
    let mut params = common.clone();
    params["inline"] = json!(true);
    let shot: ScreenshotResult = decode(&client.call("screenshot", params).await?)?;
    let bytes = match &shot.data_b64 {
        Some(data) => base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| Failure::Local(format!("the daemon sent bad image data: {e}")))?,
        None => std::fs::read(&shot.path)
            .map_err(|e| Failure::Local(format!("cannot read the fixture screenshot: {e}")))?,
    };
    std::fs::write(dir.join(format!("{name}.png")), bytes)
        .map_err(|e| Failure::Local(format!("cannot write the fixture screenshot: {e}")))?;
    Ok(())
}

fn stop_daemon() -> ExitCode {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        eprintln!("error: cannot start the async runtime");
        return ExitCode::from(1);
    };
    let mut still_there = false;
    let runners = phonedriver_ios::runner::parents(&socket::home());
    let mut daemon = None;
    match rt.block_on(crate::client::stop_daemon(&socket::socket_path())) {
        Ok(Some(reply)) => {
            daemon = reply["pid"].as_u64().and_then(|p| u32::try_from(p).ok());
            println!("stopped the daemon (pid {})", reply["pid"]);
            let (removed, left) = crate::profile::ended(&reply);
            still_there = !left.is_empty();
            for line in removed.iter().chain(&left) {
                println!("{line}");
            }
        }
        Ok(None) => println!("no daemon is running"),
        Err(f) => {
            eprintln!("error: {}", f.message());
            return ExitCode::from(f.exit_code());
        }
    }
    let ended = phonedriver_ios::runner::end_orphans(&socket::home());
    match phonedriver_ios::runner::left_behind(&ended, &runners, daemon) {
        0 => {}
        1 => println!("ended 1 iOS runner an earlier daemon had left running"),
        left => println!("ended {left} iOS runners an earlier daemon had left running"),
    }
    phonedriver_ios::simulator::keep_forks_in(socket::home().join("sims"));
    rt.block_on(phonedriver_ios::device::put_back_xctest_logs(
        &socket::home(),
    ));
    if still_there {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

/// The packages in a comma list such as `com.example.app, com.example.other`; blanks are dropped.
fn apps_under_test(list: Option<&str>) -> Vec<String> {
    list.unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect()
}

// A `set` whose field opens a date picker nests `act_now` three times and overflowed tokio's 2 MiB worker stack in a
// macOS debug build (Honor X8, 2026-11-29); it needed between 2 and 3 MiB. The same day an iOS date did it on the
// iPhone 17 Simulator, and an XPC send did it about once in 20 taps on an iOS 27 iPhone with nothing installed (D184).
const DAEMON_STACK: usize = 16 * 1024 * 1024;

fn daemon_runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .thread_stack_size(DAEMON_STACK)
        .enable_all()
        .build()
}

fn run_stdio(env: &[String]) -> ExitCode {
    if let Err(why) = crate::farm::bridge::apply_env(env) {
        eprintln!("error: {why}");
        return ExitCode::from(2);
    }
    let Ok(rt) = daemon_runtime() else {
        eprintln!("error: cannot start the async runtime");
        return ExitCode::from(1);
    };
    match rt.block_on(crate::farm::bridge::run()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("error: {why}");
            ExitCode::from(1)
        }
    }
}

fn run_daemon(trace: TraceOptions) -> ExitCode {
    let Ok(rt) = daemon_runtime() else {
        eprintln!("error: cannot start the async runtime");
        return ExitCode::from(1);
    };
    let app_scope = match AppScope::parse(
        &std::env::var("PHONEDRIVER_APP_SCOPE").unwrap_or_default(),
    ) {
        Ok(scope) => scope,
        Err(why) => {
            eprintln!(
                "error: PHONEDRIVER_APP_SCOPE {why}: list packages such as com.example.app,com.example.other"
            );
            return ExitCode::from(1);
        }
    };
    let code = rt.block_on(async {
        let sources = Sources(vec![
            #[cfg(feature = "android")]
            ("android:", Arc::new(AdbSource::from_env(&socket::home()))),
            ("sim:", Arc::new(SimSource::new(socket::home()))),
            ("ios:", Arc::new(PhysicalSource::new(socket::home()))),
        ]);
        let daemon = Daemon::start(
            Arc::new(sources),
            Config {
                home: socket::home(),
            },
            trace,
            apps_under_test(std::env::var("PHONEDRIVER_APPS_UNDER_TEST").ok().as_deref()),
            crate::daemon::policy::Policy::from_env(&socket::home()),
            app_scope,
        );
        daemon.notify_on_the_desktop();
        let listener = match socket::listen(&socket::socket_path()).await {
            Ok(l) => l,
            Err(e) => {
                eprintln!(
                    "error: cannot listen on {}: {e}",
                    socket::socket_path().display()
                );
                return ExitCode::from(1);
            }
        };
        println!("ready {}", std::process::id());
        phonedriver_ios::device::put_back_xctest_logs(&socket::home()).await;
        match daemon.serve_on(listener).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::from(1)
            }
        }
    });
    // A source read past its limit leaves its match running on a blocking thread, which the runtime's drop would
    // wait for: the daemon would close its socket and live on, and the next call would start a second one (D909).
    rt.shutdown_background();
    code
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn a_listing_names_the_files_it_could_not_offer() {
        let r = json!({"now": 0, "more": 0, "unnamed": 2});
        let said = listed(&[], &r, Some("Download"));
        assert!(said.contains("no files in Download"), "{said}");
        assert!(said.contains("left out for their names: 2"), "{said}");
    }

    #[test]
    fn the_orders_in_force_at_save_join_the_ones_a_step_was_recorded_with() {
        let mut steps = vec![json!({"method": "act", "params": {}, "expect": ["net"]})];
        super::keep_orders(&mut steps, &json!(["alerts:allow"]), &[]).unwrap();
        let kept = steps[0]["expect"].to_string();
        assert!(
            kept.contains("net") && kept.contains("alerts:allow"),
            "{kept}"
        );
    }

    #[test]
    fn a_matrix_takes_default_in_its_list_of_sizes() {
        let sizes = vec!["default".to_string(), "720x1280@320".to_string()];
        let args = super::matrix_args(
            std::path::PathBuf::from("a.steps"),
            vec![("size", sizes.clone())],
            Vec::new(),
            false,
            Vec::new(),
            None,
            Vec::new(),
        );
        assert_eq!(args.ok().map(|a| a.axes), Some(vec![("size", sizes)]));
    }

    #[test]
    fn a_hash_names_an_element_by_its_id_and_keeps_the_text_for_a_label_that_starts_with_one() {
        assert_eq!(
            super::parse_target("#tab-map"),
            json!({"id": "tab-map", "text": "#tab-map"})
        );
        assert_eq!(super::parse_target("#"), json!({"text": "#"}));
        assert_eq!(super::parse_target("# 1"), json!({"text": "# 1"}));
    }

    #[test]
    fn devices_say_a_phone_is_stopped_and_that_its_keys_stop_the_agent() {
        let entry = |id: &str, stopped: serde_json::Value| {
            json!({"id": id, "model": "X8", "os": "Android API 33", "tier": "agent", "capabilities": "TREE",
                   "leased_by": null, "stopped": stopped})
        };
        let phone = super::device_table(
            &json!([entry(
                "android:HX8TEST000000001",
                json!({"on": "phone", "at": "14:02:07"})
            )]),
            None,
        );
        assert!(
            phone.contains("stopped on the phone at 14:02:07"),
            "{phone}"
        );
        assert!(
            phone.ends_with(
                "\nVolume Down twice on a phone stops the agent; tell the agent to go on, or run `phonedriver resume`"
            ),
            "{phone}"
        );
        let emulator = super::device_table(
            &json!([entry("android:emulator-5554", serde_json::Value::Null)]),
            None,
        );
        assert!(!emulator.contains("Volume Down"), "{emulator}");
    }

    fn burn(depth: u32) -> u32 {
        let block = std::hint::black_box([depth as u8; 64 * 1024]);
        if depth == 0 {
            return 0;
        }
        u32::from(block[1]) + burn(depth - 1)
    }

    #[test]
    fn the_daemon_s_workers_have_room_for_a_set_that_opens_a_picker() {
        let rt = super::daemon_runtime().unwrap();
        let sum = rt.block_on(async { tokio::spawn(async { burn(96) }).await.unwrap() });
        assert_eq!(sum, 96 * 97 / 2);
    }

    /// A switch as two replays of one run saw it: its picture differs from the kept one until the app draws again.
    struct Frozen {
        began: tokio::time::Instant,
        for_ms: u64,
    }

    #[async_trait::async_trait]
    impl super::Shots<Vec<u8>, ()> for Frozen {
        async fn next(&mut self) -> Result<Vec<u8>, ()> {
            Ok(
                if self.began.elapsed() < std::time::Duration::from_millis(self.for_ms) {
                    b"halfway".to_vec()
                } else {
                    b"kept".to_vec()
                },
            )
        }
    }

    async fn looked_at(frozen_ms: u64) -> super::Looked<Vec<u8>> {
        let thumb = phonedriver_core::geometry::Rect {
            x: 386.0,
            y: 97.0,
            w: 27.0,
            h: 27.0,
        };
        let compare = |now: &Vec<u8>| -> Result<crate::compare::Report, ()> {
            Ok(if now == b"kept" {
                crate::compare::Report::default()
            } else {
                crate::compare::Report {
                    regions: vec![thumb],
                    share: 0.002,
                    text: vec![crate::compare::TextChange::Removed {
                        text: "e".into(),
                        at: thumb,
                    }],
                    unread: None,
                }
            })
        };
        let mut shots = Frozen {
            began: tokio::time::Instant::now(),
            for_ms: frozen_ms,
        };
        super::look(
            b"halfway".to_vec(),
            &mut shots,
            compare,
            |a: &Vec<u8>, b: &Vec<u8>| Ok(a == b),
        )
        .await
        .unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn a_screen_whose_app_drew_nothing_for_two_and_a_half_seconds_still_matches_when_it_does()
    {
        assert!(matches!(looked_at(2584).await, super::Looked::Same(_)));
    }

    #[tokio::test(start_paused = true)]
    async fn a_screen_that_stays_different_is_told_with_its_picture_once_it_has_been_still() {
        let began = tokio::time::Instant::now();
        let super::Looked::Different(report, now) = looked_at(60_000).await else {
            panic!("a screen that never matched was not told");
        };
        assert_eq!(now, b"halfway");
        assert_eq!(report.regions.len(), 1);
        assert!(began.elapsed() <= super::LOOK_FOR, "{:?}", began.elapsed());
    }

    /// The tab button just tapped, as an API 37 emulator drew it: shaded for about a second after the tap, then not.
    /// `unread` is why a host with no OCR did not compare the text.
    async fn shaded_for(ms: u64, unread: Option<&str>) -> super::Looked<Vec<u8>> {
        let button = phonedriver_core::geometry::Rect {
            x: 88.0,
            y: 56.0,
            w: 88.0,
            h: 40.0,
        };
        let compare = |now: &Vec<u8>| -> Result<crate::compare::Report, ()> {
            Ok(if now == b"kept" {
                crate::compare::Report::default()
            } else {
                crate::compare::Report {
                    regions: vec![button],
                    share: 0.009,
                    unread: unread.map(String::from),
                    ..Default::default()
                }
            })
        };
        let mut shots = Frozen {
            began: tokio::time::Instant::now(),
            for_ms: ms,
        };
        super::look(
            b"halfway".to_vec(),
            &mut shots,
            compare,
            |a: &Vec<u8>, b: &Vec<u8>| Ok(a == b),
        )
        .await
        .unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn a_press_shading_that_clears_leaves_no_region_note() {
        assert!(matches!(
            shaded_for(1200, None).await,
            super::Looked::Same(_)
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn where_text_cannot_be_read_a_shading_that_clears_matches_and_one_that_stays_stops() {
        let why = Some("no engine");
        assert!(matches!(
            shaded_for(1200, why).await,
            super::Looked::Same(_)
        ));
        assert!(matches!(
            shaded_for(60_000, why).await,
            super::Looked::Different(..)
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn a_region_with_no_text_that_stays_changed_is_noted_once_it_has_been_still() {
        let began = tokio::time::Instant::now();
        let super::Looked::Silent(now, regions) = shaded_for(60_000, None).await else {
            panic!("a region that stayed changed was not noted");
        };
        assert_eq!((now, regions), (b"halfway".to_vec(), 1));
        assert!(began.elapsed() >= super::STILL_FOR, "{:?}", began.elapsed());
        assert!(began.elapsed() <= super::LOOK_FOR, "{:?}", began.elapsed());
    }

    #[tokio::test(start_paused = true)]
    async fn a_screen_is_not_kept_while_a_press_shading_is_on_it() {
        let mut shots = Frozen {
            began: tokio::time::Instant::now(),
            for_ms: 1200,
        };
        let (_, kept) = super::at_rest(
            b"halfway".to_vec(),
            &mut shots,
            |a: &Vec<u8>, b: &Vec<u8>| Ok(a == b),
        )
        .await
        .unwrap();
        assert_eq!(kept, b"kept");
    }

    #[test]
    fn the_command_list_names_every_command_and_the_help_names_no_missing_readme_section() {
        use clap::CommandFactory;
        let usage = super::usage();
        for verb in super::Cli::command()
            .get_subcommands()
            .filter(|c| !c.is_hide_set())
        {
            assert!(
                usage.lines().any(|l| l.trim() == verb.get_name()),
                "{} is missing from {usage}",
                verb.get_name()
            );
        }
        assert!(
            !super::AFTER_HELP.contains("README"),
            "{}",
            super::AFTER_HELP
        );
        let reference = include_str!("../../../docs/reference.md");
        assert!(
            reference.contains("\n## Debugging\n")
                && reference.contains("\n## Environment variables\n")
        );
    }

    #[test]
    fn a_saved_step_that_is_not_an_action_gets_no_action_key_and_an_old_one_is_dropped() {
        let shell = json!({"method": "shell", "params": {"command": "exit 3"}});
        let typed = json!({"method": "act", "params": {"action": {"kind": "type", "text": "", "secret": true}}});
        let mut steps = vec![shell.clone(), typed];
        super::name_secrets(&mut steps);
        assert_eq!(steps[0], shell);
        assert_eq!(
            steps[1]["params"]["action"]["secret_env"],
            "PHONEDRIVER_SECRET_1"
        );
        let saved_by_0_1_7 = json!({"command": "exit 3", "action": null, "device": "fake:1"});
        assert_eq!(
            super::own_params(&saved_by_0_1_7),
            json!({"command": "exit 3"})
        );
    }

    #[test]
    fn the_apps_under_test_list_splits_on_commas_and_drops_blanks() {
        assert_eq!(
            super::apps_under_test(Some(" com.example.app, ,com.example.other,")),
            vec!["com.example.app", "com.example.other"]
        );
        assert!(super::apps_under_test(None).is_empty());
        assert!(super::apps_under_test(Some("")).is_empty());
    }

    use super::*;

    #[test]
    fn logs_net_with_nothing_seen_says_where_requests_are_seen_from_on_every_platform() {
        for failed in [false, true] {
            let said = show_requests(&serde_json::json!({"requests": []}), failed);
            assert!(said.contains("`launch <app> --net`"), "{said}");
            assert!(said.contains("iOS Simulator"), "{said}");
        }
    }

    fn unchanged(summary: &str) -> Value {
        json!({"ok": true, "summary": summary, "settled": true, "settle_ms": 300, "changed": false,
               "observation": {"header": {"device": {"id": "fake:1", "model": "Fake", "os": "FakeOS 1",
               "screen": {"w": 360.0, "h": 800.0}, "orientation": "portrait"}, "app": null, "keyboard": null,
               "alerts": [], "secure_hidden": false, "settle": null},
               "text": "", "kind": "diff", "changed": false, "settled": true, "settle_ms": 300, "loading": false}})
    }

    #[test]
    fn only_a_tap_that_changed_nothing_is_told_it_may_have_missed() {
        let said = |summary: &str| show_action(&unchanged(summary), false).unwrap();
        assert!(said("tapped @e3 button \"Save\"").contains("the tap may have missed"));
        assert!(
            said("long-pressed 600 ms @e3 button \"Save\"").contains("the tap may have missed")
        );
        for other in [
            "screen settled",
            "swiped up",
            "pressed back",
            "scrolled down 1 time",
        ] {
            let out = said(other);
            assert!(!out.contains("tap may have missed"), "{other}: {out}");
        }
        assert!(
            said("swiped up").contains("nothing changed"),
            "{}",
            said("swiped up")
        );
        assert!(
            !said("screen settled").contains("hint:"),
            "{}",
            said("screen settled")
        );
    }

    #[test]
    fn an_empty_secret_is_refused_and_a_blank_file_name_is_not_a_name() {
        assert_eq!(secret_of("hunter2\n").as_deref(), Ok("hunter2"));
        assert_eq!(secret_of(" a b ").as_deref(), Ok(" a b "));
        assert!(secret_of("").unwrap_err().contains("secret is empty"));
        assert!(secret_of("\n").is_err() && secret_of("\r\n").is_err());
        assert!(blank_name(std::path::Path::new("")) && blank_name(std::path::Path::new("  ")));
        assert!(!blank_name(std::path::Path::new("a b.steps")));
    }

    /// Issue #41: a saved contact flow ended with `wait "{{first}} {{last}}"`, which passed with the wrong number.
    /// `save` names each typed value no later step reads back.
    #[test]
    fn save_names_each_typed_value_no_later_wait_reads_back() {
        let typed = |text: &str| json!({"method": "act", "params": {"action": {"kind": "type", "text": text, "into": {"text": "Phone"}}}});
        let tap = json!({"method": "act", "params": {"action": {"kind": "tap", "target": {"text": "Save"}}}});
        let wait = |text: &str| json!({"method": "wait", "params": {"condition": {"appears": {"text": text, "role": null}}}});
        let saved = show_saved(
            "c.steps",
            &[typed("Ada"), typed("0655555552"), tap.clone(), wait("Ada")],
            false,
        );
        assert!(
            saved.contains("no step reads back \"0655555552\" after typing it"),
            "{saved}"
        );
        assert!(!saved.contains("\"Ada\" after"), "{saved}");
        let saved = show_saved(
            "c.steps",
            &[typed("0655555552"), tap, wait("0655555552")],
            false,
        );
        assert!(!saved.contains("reads back"), "{saved}");
    }

    #[test]
    fn an_open_that_names_an_app_is_described_with_its_address() {
        let open = |app: Value| {
            Replay::describe(&json!({"method": "act",
                "params": {"action": {"kind": "open", "url": "putb://tab/list", "app": app}}}))
        };
        assert_eq!(
            open(json!("dev.example")),
            "open putb://tab/list --app dev.example"
        );
        assert_eq!(open(Value::Null), "open putb://tab/list");
    }

    #[test]
    fn a_wait_step_is_described_as_the_command_that_waits() {
        let wait =
            |c: Value| Replay::describe(&json!({"method": "wait", "params": {"condition": c}}));
        assert_eq!(
            wait(json!({"appears": {"text": "Name", "role": null}})),
            "wait \"Name\""
        );
        assert_eq!(
            wait(json!({"gone": {"text": "Loading", "role": null}})),
            "wait gone:\"Loading\""
        );
        assert_eq!(
            wait(json!({"appears": {"id": "com.example:id/ok"}})),
            "wait com.example:id/ok"
        );
        assert_eq!(wait(json!({"settled": true})), "wait settled");
    }

    fn tap(autonomous: bool) -> Verb {
        Verb::Tap {
            target: "Pay".into(),
            role: None,
            count: None,
            long: None,
            select: None,
            autonomous,
        }
    }

    #[test]
    fn back_and_home_are_presses() {
        assert_eq!(
            parse_step_line("back").unwrap(),
            json!({"kind": "press", "key": "back"})
        );
        assert_eq!(
            parse_step_line("home").unwrap(),
            json!({"kind": "press", "key": "home"})
        );
        let help = command().render_help().to_string();
        assert!(!help.contains("\n  back"), "{help}");
    }

    #[test]
    fn an_unlabeled_screenshot_takes_within_and_not_marks_and_replies_in_one_block() {
        let Some(Verb::Screenshot {
            unlabeled, within, ..
        }) = Cli::try_parse_from([
            "phonedriver",
            "screenshot",
            "--unlabeled",
            "--within",
            "@e3",
        ])
        .unwrap()
        .command
        else {
            panic!("a screenshot");
        };
        assert!(unlabeled && within.as_deref() == Some("@e3"));
        assert!(
            Cli::try_parse_from(["phonedriver", "screenshot", "--unlabeled", "--marks"]).is_err()
        );
        let shot = ScreenshotResult {
            path: String::new(),
            width: 196,
            height: 72,
            scale: 1.0,
            data_b64: None,
            marks: None,
            status_bar: None,
            system_strip: None,
            transient: Vec::new(),
            origin: None,
            unlabeled: None,
            unexplained: None,
        };
        let refs = [14, 15, 19].map(phonedriver_core::element::Ref);
        assert_eq!(
            unlabeled_reply(&refs, &shot, "/tmp/01J.png"),
            "ok 3 unlabeled controls · 196x72 px · /tmp/01J.png\ne14 e15 e19"
        );
        assert_eq!(
            unlabeled_reply(&refs[..1], &shot, "/tmp/01J.png"),
            "ok 1 unlabeled control · 196x72 px · /tmp/01J.png\ne14"
        );
        assert_eq!(
            unlabeled_reply(&[], &shot, ""),
            "ok no unlabeled controls on this screen"
        );
    }

    #[test]
    fn a_screenshot_takes_its_file_as_a_plain_argument_or_after_the_flag() {
        for words in [
            ["phonedriver", "screenshot", "shot.png"].as_slice(),
            ["phonedriver", "screenshot", "-o", "shot.png"].as_slice(),
        ] {
            let Some(Verb::Screenshot { output, file, .. }) =
                Cli::try_parse_from(words).unwrap().command
            else {
                panic!("{words:?} is a screenshot");
            };
            assert_eq!(
                output.or(file),
                Some(PathBuf::from("shot.png")),
                "{words:?}"
            );
        }
        assert!(
            Cli::try_parse_from(["phonedriver", "screenshot", "a.png", "-o", "b.png"]).is_err(),
            "two files for one picture"
        );
    }

    #[test]
    fn every_command_takes_the_global_numbers_without_a_panic() {
        use clap::FromArgMatches;
        fn paths(cmd: &clap::Command, at: &[String], all: &mut Vec<Vec<String>>) {
            for sub in cmd.get_subcommands() {
                let path = [at, &[sub.get_name().to_string()]].concat();
                paths(sub, &path, all);
                all.push(path);
            }
        }
        // A command's required arguments are not given: clap still hands over the options it did read.
        fn lenient(cmd: clap::Command) -> clap::Command {
            cmd.ignore_errors(true).mut_subcommands(lenient)
        }
        let mut all = Vec::new();
        paths(&command(), &[], &mut all);
        assert!(all.len() > 60, "{}", all.len());
        for path in all {
            for flag in ["--timeout", "--expect-change"] {
                let mut args = vec!["phonedriver".to_string()];
                args.extend(path.clone());
                args.extend([flag.to_string(), "1".to_string()]);
                let matches = lenient(command())
                    .try_get_matches_from(&args)
                    .unwrap_or_else(|e| panic!("{args:?}: {e}"));
                let _ = Cli::from_arg_matches(&matches);
            }
        }
    }

    #[test]
    fn the_mcp_server_takes_the_device_flag() {
        use clap::FromArgMatches;
        let cli = |args: &[&str]| {
            Cli::from_arg_matches(&command().try_get_matches_from(args).unwrap()).unwrap()
        };
        let pinned = cli(&["phonedriver", "--device", "android:emulator-5554", "mcp"]);
        assert_eq!(pinned.device.as_deref(), Some("android:emulator-5554"));
        let after = cli(&["phonedriver", "mcp", "--device", "android:emulator-5556"]);
        assert_eq!(after.device.as_deref(), Some("android:emulator-5556"));
    }

    #[test]
    fn expect_is_repeatable_on_the_commands_that_act_and_the_verb_sets_orders() {
        use clap::FromArgMatches;
        let cli = |args: &[&str]| {
            Cli::from_arg_matches(&command().try_get_matches_from(args).unwrap()).unwrap()
        };
        let launch = cli(&[
            "phonedriver",
            "launch",
            "Chrome",
            "--expect",
            "dismiss:\"No thanks\"",
            "--expect",
            "alerts:deny",
        ]);
        assert_eq!(launch.expect, ["dismiss:\"No thanks\"", "alerts:deny"]);
        let set = cli(&["phonedriver", "expect", "alerts:allow", "dismiss:Later"]);
        assert!(matches!(
            set.command,
            Some(Verb::Expect { orders, clear: false }) if orders == ["alerts:allow", "dismiss:Later"]
        ));
        let clear = cli(&["phonedriver", "expect", "--clear"]);
        assert!(matches!(
            clear.command,
            Some(Verb::Expect { clear: true, .. })
        ));
        assert!(
            command()
                .try_get_matches_from(["phonedriver", "snapshot", "--expect", "x"])
                .is_ok()
        );
    }

    #[test]
    fn the_orders_in_force_read_as_one_per_line() {
        let orders = json!({"orders": ["dismiss:\"No thanks\"", "alerts:deny"]});
        assert_eq!(
            show_orders(&orders, false, false),
            "dismiss:\"No thanks\"\nalerts:deny"
        );
        assert_eq!(
            show_orders(&orders, false, true),
            "ok standing orders set (2)\ndismiss:\"No thanks\"\nalerts:deny"
        );
        assert_eq!(
            show_orders(&json!({"orders": []}), false, false),
            "no standing orders"
        );
        assert_eq!(
            show_orders(&json!({"orders": []}), true, false),
            "ok standing orders cleared"
        );
    }

    #[test]
    fn the_guard_is_off_only_by_the_flag_or_the_environment() {
        assert_eq!(guard_override(&tap(false), None, None), None);
        assert_eq!(guard_override(&tap(false), None, Some("on")), None);
        assert_eq!(guard_override(&tap(false), None, Some("")), None);
        assert_eq!(
            guard_override(&tap(true), None, None),
            Some(Approval::Autonomous)
        );
        assert_eq!(
            guard_override(&tap(false), None, Some("off")),
            Some(Approval::Autonomous)
        );
        assert_eq!(
            guard_override(&tap(false), None, Some("OFF")),
            Some(Approval::Autonomous)
        );
        assert_eq!(
            guard_override(&tap(false), Some(Approval::Once), None),
            Some(Approval::Once)
        );
    }

    #[test]
    fn the_guard_off_forces_every_shell_and_setting_call() {
        assert!(!forced(false, None));
        assert!(!forced(false, Some("on")));
        assert!(forced(true, None));
        assert!(forced(false, Some("off")));
        assert!(forced(false, Some("OFF")));
    }

    #[test]
    fn the_ask_list_takes_the_opt_in_categories_and_refuses_the_rest() {
        use phonedriver_core::error::Category::{Delete, Install, Send};
        assert_eq!(parse_ask(None), Ok(vec![]));
        assert_eq!(parse_ask(Some("")), Ok(vec![]));
        assert_eq!(parse_ask(Some("send")), Ok(vec![Send]));
        assert_eq!(
            parse_ask(Some(" Send, delete ,INSTALL,send,")),
            Ok(vec![Send, Delete, Install])
        );
        for bad in ["sned", "all", "payment", "send;delete"] {
            let e = parse_ask(Some(bad)).unwrap_err();
            assert!(
                e.contains("PHONEDRIVER_ASK") && e.contains("send, delete, install"),
                "{e}"
            );
        }
    }

    fn action(changed: bool, kind: &str, text: &str) -> Value {
        json!({
            "ok": true, "summary": "tapped @e1", "settled": true, "settle_ms": 400, "changed": changed,
            "observation": {
                "header": {}, "text": text, "kind": kind, "changed": changed, "settled": true,
                "settle_ms": 400, "loading": false
            }
        })
    }

    #[test]
    fn an_action_that_drew_a_screen_with_no_element_list_does_not_say_no_element_changed() {
        let mut home = action(true, "diff", "");
        home["observation"]["empty"] = json!(true);
        assert_eq!(
            show_action(&home, false).unwrap(),
            format!("ok tapped @e1 · the screen changed\n{EMPTY_SCREEN}")
        );
    }

    #[test]
    fn a_tap_that_redraws_without_changing_any_element_says_so() {
        let shown = show_action(&action(true, "diff", ""), false).unwrap();
        assert_eq!(shown, "ok tapped @e1 · no element changed");
        let shown = show_action(&action(true, "diff", "~ @e1 x → y"), false).unwrap();
        assert!(!shown.contains("no element changed"), "{shown}");
        let mut typed = action(true, "diff", "");
        typed["summary"] = json!("typed into @e4");
        typed["verified"] = json!(true);
        assert_eq!(
            show_action(&typed, false).unwrap(),
            "ok typed into @e4 · verified"
        );
    }

    #[test]
    fn an_unchanged_tap_with_a_reason_says_it_on_the_summary_line_and_drops_the_screenshot_hint() {
        let said = |changed: bool, summary: &str, why: Value| {
            let mut a = action(changed, "diff", "");
            a["summary"] = json!(summary);
            a["nochange"] = why;
            show_action(&a, false).unwrap()
        };
        let cases = [
            (
                false,
                r#"tapped @e3 "Save""#,
                json!({"reason": "disabled", "ref": "e3"}),
                r#"ok tapped @e3 "Save" · no change: it is disabled"#,
            ),
            (
                false,
                "tapped at 180,230",
                json!({"reason": "disabled", "ref": "e3"}),
                "ok tapped at 180,230 · no change: @e3 there is disabled",
            ),
            (
                false,
                r#"tapped @e4 "Continue""#,
                json!({"reason": "covered", "by": "e31", "label": "Cookie notice"}),
                r#"ok tapped @e4 "Continue" · no change: covered by @e31 "Cookie notice", which took the tap"#,
            ),
            (
                true,
                "tapped @e14",
                json!({"reason": "drew", "ref": "e14", "area_pt2": 3100.4}),
                "ok tapped @e14 · no text change, pixels changed in @e14 (3,100 pt²)\nhint: `phonedriver screenshot --unexplained` crops what the snapshot has no text for, `phonedriver screenshot --within @e14` that element",
            ),
            (
                true,
                r#"tapped @e2 "Dead""#,
                json!({"reason": "pressed"}),
                r#"ok tapped @e2 "Dead" · no change: the app drew the press and nothing after it"#,
            ),
            (
                false,
                r#"tapped @e2 "Dead""#,
                json!({"reason": "not_responding", "said": "Testbed isn't responding"}),
                r#"ok tapped @e2 "Dead" · no change: the system says "Testbed isn't responding""#,
            ),
        ];
        for (changed, summary, why, want) in cases {
            assert_eq!(said(changed, summary, why), want);
        }
    }

    #[test]
    fn a_reply_whose_screen_is_still_loading_says_so_in_its_first_line() {
        let mut loading = action(true, "diff", "+ @e51 progress \"in progress\"");
        loading["observation"]["loading"] = json!(true);
        let shown = show_action(&loading, false).unwrap();
        assert!(
            shown.starts_with("ok tapped @e1 · still loading\n"),
            "{shown}"
        );
        let shown = show_action(&action(true, "diff", "~ @e1 x → y"), false).unwrap();
        assert!(!shown.contains("loading"), "{shown}");
    }

    #[test]
    fn a_step_line_splits_like_a_shell_line_and_parses_as_the_verb_it_names() {
        assert_eq!(
            split_words(r#"type "hello world" --into 'Name field' a\ b"#).unwrap(),
            ["type", "hello world", "--into", "Name field", "a b"]
        );
        assert_eq!(split_words(r#"tap """#).unwrap(), ["tap", ""]);
        assert!(split_words("tap 'x").is_err());
        let step = parse_step_line(r#"type "hello world" --into @e3 --submit"#).unwrap();
        assert_eq!(step["kind"], "type");
        assert_eq!(step["text"], "hello world");
        assert_eq!(step["into"], json!({"ref": "e3"}));
        assert_eq!(step["submit"], true);
        assert_eq!(
            parse_step_line("wait gone:Loading").unwrap(),
            json!({"kind": "wait", "condition": {"gone": {"text": "Loading"}}})
        );
        assert!(
            parse_step_line("type --secret")
                .unwrap_err()
                .contains("secret")
        );
        assert!(parse_step_line("devices").unwrap_err().contains("batch"));
        assert_eq!(
            parse_step_line("wait gone:Loading --timeout 800").unwrap()["timeout_ms"],
            800
        );
        for (line, flag) in [
            ("press home --device android:emulator-9999", "`--device`"),
            ("tap One --timeout 800", "`--timeout`"),
            ("tap One --no-settle", "`--no-settle`"),
        ] {
            let why = parse_step_line(line).unwrap_err();
            assert!(why.contains(flag) && why.contains("on the batch"), "{why}");
        }
        assert!(parse_step_line("").is_err());
        assert!(parse_step_line("tap").is_err());
    }

    #[test]
    fn a_shell_command_that_leaves_the_screen_alone_gets_no_missed_tap_hint() {
        let mut action = action(false, "diff", "");
        action["settle_ms"] = json!(250);
        action["summary"] = json!("ran");
        let shell = json!({"exit": 0, "output": "dark", "omitted": 0, "ms": 81, "timed_out": false, "action": action});
        let shown = show_shell(&shell, false).unwrap();
        assert!(shown.contains("screen: no change after 250ms"), "{shown}");
        assert!(!shown.contains("tap"), "{shown}");
    }

    #[test]
    fn a_stopped_teaching_says_what_the_other_shell_counts_beyond_the_touches() {
        assert_eq!(
            stopped_words(0),
            "ok stopped the teaching · 0 steps taught; the shell that began it saves them, and counts the app's launch and the landing check as steps too"
        );
        assert!(stopped_words(1).contains("1 step taught"));
    }

    #[test]
    fn a_reply_names_what_kept_moving_by_itself_by_ref_and_by_region() {
        let mut v = action(true, "diff", "~ @e1 x → y");
        v["animating"] =
            json!([{"ref": "e12", "region": {"x": 0.0, "y": 400.0, "w": 360.0, "h": 240.0}}]);
        let shown = show_action(&v, false).unwrap();
        assert_eq!(
            shown.lines().next().unwrap(),
            "ok tapped @e1 · animating: @e12"
        );
        v["animating"] = json!([
            {"ref": "e12", "region": {"x": 0.0, "y": 400.0, "w": 360.0, "h": 240.0}},
            {"region": {"x": 8.4, "y": 40.0, "w": 100.0, "h": 60.0}}
        ]);
        let shown = show_action(&v, false).unwrap();
        assert_eq!(
            shown.lines().next().unwrap(),
            "ok tapped @e1 · animating: @e12, the 100x60 region at 8,40"
        );
        assert!(
            !show_action(&action(true, "diff", "~ @e1 x → y"), false)
                .unwrap()
                .contains("animating")
        );
    }

    #[test]
    fn a_tap_that_changed_nothing_beside_what_moves_says_a_change_inside_it_is_not_watched() {
        let mut v = action(false, "diff", "");
        v["animating"] =
            json!([{"ref": "e12", "region": {"x": 0.0, "y": 400.0, "w": 360.0, "h": 240.0}}]);
        let shown = show_action(&v, false).unwrap();
        assert!(
            shown.starts_with("ok tapped @e1 · no change after 400ms · animating: @e12"),
            "{shown}"
        );
        assert!(
            shown.contains("a change inside it is not watched"),
            "{shown}"
        );
    }

    #[test]
    fn a_screen_that_kept_animating_while_the_video_was_behind_says_both() {
        let mut v = action(true, "diff", "~ @e1 x → y");
        v["settled"] = json!(false);
        v["settle_ms"] = json!(5020);
        v["nochange"] = json!({"reason": "behind", "ms": 1500});
        let shown = show_action(&v, false).unwrap();
        let head = shown.lines().next().unwrap();
        assert!(
            head.contains("still animating after 5020ms, read as it is now"),
            "{head}"
        );
        assert!(
            head.contains("the video was at least 1,500 ms behind the phone"),
            "{head}"
        );
    }

    #[test]
    fn a_screen_that_kept_animating_says_its_lines_were_read_after_the_wait() {
        let mut v = action(true, "full", "@e1 button \"Stay signed out\"");
        v["settled"] = json!(false);
        v["settle_ms"] = json!(9150);
        let shown = show_action(&v, false).unwrap();
        let head = shown.lines().next().unwrap();
        assert!(
            head.ends_with("still animating after 9150ms, read as it is now"),
            "{head}"
        );
    }

    #[test]
    fn wait_takes_vpn_state_and_a_log_line_beside_a_text_and_a_target_that_is_gone() {
        assert_eq!(wait_condition("vpn:up", None), json!({"vpn": "up"}));
        assert_eq!(wait_condition("vpn:down", None), json!({"vpn": "down"}));
        assert_eq!(
            wait_condition("log:code=|ready", Some("Example")),
            json!({"log": {"pattern": "code=|ready", "app": "Example"}})
        );
        assert_eq!(
            wait_condition("log:x", None),
            json!({"log": {"pattern": "x", "app": null}})
        );
        assert_eq!(
            wait_condition("gone:Loading", None),
            json!({"gone": {"text": "Loading"}})
        );
        assert_eq!(
            parse_step_line("wait log:ready --app Example").unwrap(),
            json!({"kind": "wait", "condition": {"log": {"pattern": "ready", "app": "Example"}}})
        );
        assert_eq!(
            parse_step_line("wait vpn:up").unwrap(),
            json!({"kind": "wait", "condition": {"vpn": "up"}})
        );
    }

    #[test]
    fn a_saved_vpn_or_log_wait_reads_as_one_in_a_replay() {
        let d = |c: Value| Replay::describe(&json!({"method": "wait", "params": {"condition": c}}));
        assert_eq!(d(json!({"vpn": "up"})), "wait vpn:up");
        assert_eq!(
            d(json!({"log": {"pattern": "ready", "app": null}})),
            "wait log:ready"
        );
        assert_eq!(
            d(json!({"notification": {"pattern": "code", "app": null}})),
            "wait notification:code"
        );
        assert_eq!(
            parse_step_line("wait notification:code --app Bank").unwrap(),
            json!({"kind": "wait", "condition": {"notification": {"pattern": "code", "app": "Bank"}}})
        );
        assert_eq!(
            Replay::describe(
                &json!({"method": "act", "params": {"action": {"kind": "scroll", "direction": "down", "collect": 60}}})
            ),
            "scroll down --collect 60"
        );
        assert_eq!(
            parse_step_line("scroll down --collect").unwrap(),
            json!({"kind": "scroll", "direction": "down", "collect": 100})
        );
    }

    #[test]
    fn a_saved_apps_step_reads_as_the_command_that_made_it() {
        let d = |p: Value| Replay::describe(&json!({"method": "app", "params": p}));
        assert_eq!(
            d(json!({"action": "install", "path": "app/build/app-debug.apk"})),
            "apps install app/build/app-debug.apk"
        );
        assert_eq!(
            d(json!({"action": "grant", "app": "Maps", "permissions": ["location", "camera"]})),
            "apps grant Maps location camera"
        );
        assert_eq!(
            d(json!({"action": "clear", "app": "Shop", "permissions": []})),
            "apps clear Shop"
        );
    }

    #[test]
    fn the_network_view_prints_a_line_for_each_network_then_what_was_not_given() {
        let shown = show_network(&json!({
            "networks": [
                {"id": 101, "transports": ["wifi"], "default": true, "interface": "wlan0", "dns": ["10.0.2.3"], "uids": [], "underlying": []},
                {"id": 102, "transports": ["wifi", "vpn"], "default": false, "interface": "tun0", "dns": ["10.77.0.1"],
                 "owner": "dev.example.vpn", "uids": ["0-99999"], "underlying": [101]}],
            "always_on_vpn": "dev.example.vpn",
            "lockdown": true,
            "missing": ["private DNS"]
        }));
        assert_eq!(
            shown,
            "101 wifi (default) on wlan0 · dns 10.0.2.3\n102 wifi+vpn of dev.example.vpn on tun0 for uids 0-99999 over 101 · dns 10.77.0.1\nalways-on vpn dev.example.vpn\nlockdown on\nnot given: private DNS"
        );
        let none = show_network(&json!({"networks": [], "missing": []}));
        assert_eq!(
            none,
            "no network is up\nprivate dns ?\nalways-on vpn none\nlockdown off"
        );
    }

    #[test]
    fn a_turn_that_changed_nothing_says_the_app_may_not_turn_and_says_nothing_about_taps() {
        for key in ["landscape", "portrait"] {
            let mut v = action(false, "diff", "");
            v["summary"] = json!(format!("pressed {key}"));
            let shown = show_action(&v, false).unwrap();
            let hint = shown.lines().find(|l| l.starts_with("hint: ")).unwrap();
            assert_eq!(
                hint,
                "hint: the screen did not turn: it was already that way, or the app in front supports one orientation only (an iPhone's home screen, most launchers)"
            );
        }
    }

    #[test]
    fn a_keyboard_that_was_already_hidden_does_not_say_nothing_changed() {
        let mut v = action(false, "diff", "");
        v["summary"] = json!("keyboard already hidden");
        let shown = show_action(&v, false).unwrap();
        assert!(!shown.contains("hint:"), "{shown}");
    }

    #[test]
    fn a_lock_that_changed_nothing_says_the_screen_is_off_and_the_next_action_wakes_it() {
        let mut v = action(false, "diff", "");
        v["summary"] = json!("pressed lock");
        let shown = show_action(&v, false).unwrap();
        let hint = shown.lines().find(|l| l.starts_with("hint: ")).unwrap();
        assert_eq!(
            hint,
            "hint: a locked screen shows nothing to read: the next action wakes it, and `phonedriver screenshot` shows the picture"
        );
    }

    #[test]
    fn a_no_change_hint_does_not_send_the_reader_to_wait_for_a_screen_that_has_settled() {
        let mut v = action(false, "diff", "");
        v["settle_ms"] = json!(502);
        let shown = show_action(&v, false).unwrap();
        assert!(shown.contains("no change after 502ms"), "{shown}");
        let hint = shown.lines().find(|l| l.starts_with("hint: ")).unwrap();
        assert!(!hint.contains("wait settled"), "{hint}");
        assert!(hint.contains("`phonedriver screenshot`"), "{hint}");
    }

    #[test]
    fn the_third_action_that_changed_nothing_is_told_to_stop_repeating_it() {
        let mut v = action(false, "diff", "");
        v["settle_ms"] = json!(502);
        v["unchanged_repeats"] = json!(3);
        let shown = show_action(&v, false).unwrap();
        let hints: Vec<&str> = shown.lines().filter(|l| l.starts_with("hint: ")).collect();
        assert_eq!(
            hints,
            [
                "hint: this changed nothing 3 times in a row, so do not repeat it: `phonedriver screenshot` shows the screen, or act on another target; a person can run `phonedriver why`"
            ],
            "{shown}"
        );
    }

    #[test]
    fn a_tree_change_nothing_drew_is_listed_under_words_that_do_not_credit_the_tap() {
        let mut v = action(true, "diff", "+ @e51 group \"Toolbar\"");
        v["summary"] = json!("tapped @e6 \"B3\"");
        v["settle_ms"] = json!(501);
        v["changed"] = json!(false);
        v["nochange"] = json!({"reason": "undrawn"});
        let shown = show_action(&v, false).unwrap();
        assert_eq!(
            shown,
            "ok tapped @e6 \"B3\" · nothing was drawn after the tap; the changes below drew nothing\n+ @e51 group \"Toolbar\"",
        );
    }

    #[test]
    fn a_change_on_a_screen_already_moving_says_so() {
        let mut v = action(true, "full", "@e1 button \"Apps\"");
        v["summary"] = json!("tapped @e6 \"B3\"");
        v["settle_ms"] = json!(900);
        v["moving"] = json!(true);
        let shown = show_action(&v, false).unwrap();
        assert_eq!(
            shown.lines().next().unwrap(),
            "ok tapped @e6 \"B3\" · new screen · the screen was already changing when the tap began",
            "{shown}"
        );
    }

    #[test]
    fn a_tap_on_a_simulator_that_drew_nothing_says_the_change_came_before_it_and_the_third_names_doctor()
     {
        let mut v = action(true, "full", "@e1 button \"Apps\"");
        v["summary"] = json!("tapped @e6 \"B3\"");
        v["settle_ms"] = json!(501);
        v["changed"] = json!(false);
        v["nochange"] = json!({"reason": "before"});
        v["untouched"] = json!({"taps": 3, "device": "sim:ABCD"});
        let shown = show_action(&v, false).unwrap();
        assert_eq!(
            shown.lines().next().unwrap(),
            "ok tapped @e6 \"B3\" · nothing changed after the tap; the screen had changed before it",
            "{shown}"
        );
        let hints: Vec<&str> = shown.lines().filter(|l| l.starts_with("hint: ")).collect();
        assert_eq!(
            hints,
            [
                "hint: none of the last 3 taps changed anything, so the Simulator may not be delivering touches: run `phonedriver doctor --device sim:ABCD` to check"
            ],
            "{shown}"
        );
        assert!(!shown.contains("new screen"), "{shown}");
    }

    #[test]
    fn a_replayed_step_after_which_the_app_stopped_says_so() {
        let crashed = json!({"crashed": {"app": "com.example", "what": "java.lang.IllegalStateException: boom"}});
        assert_eq!(
            crash_note(&crashed),
            " · crashed: java.lang.IllegalStateException: boom"
        );
        assert_eq!(crash_note(&json!({"changed": true})), "");
    }

    #[test]
    fn an_app_android_declared_unanswering_is_told_apart_from_a_crash() {
        let mut v = action(false, "diff", "");
        v["crashed"] = json!({"app": "com.example", "what": "Input dispatching timed out", "not_responding": true});
        let shown = show_action(&v, false).unwrap();
        assert!(
            shown.contains("\nnot responding: com.example stopped answering during this action: Input dispatching timed out\nhint: `snapshot` shows what is in front now; if Android put its \"isn't responding\" dialog up, its buttons close the app or wait for it"),
            "{shown}"
        );
        assert!(!shown.contains("crashed"), "{shown}");
        v["crashed"]["earlier"] = json!(true);
        let shown = show_action(&v, false).unwrap();
        assert!(
            shown.contains("stopped answering before this action, and no reply has said so: "),
            "{shown}"
        );
        assert_eq!(
            crash_note(&v),
            " · not responding: Input dispatching timed out"
        );
    }

    #[test]
    fn an_action_that_crashed_the_app_prints_the_crash_and_how_to_read_the_log() {
        let mut v = action(true, "full", "@e1 button \"Apps\"");
        v["crashed"] = json!({"app": "com.example", "what": "java.lang.IllegalStateException: boom at com.example.Main.onClick(Main.kt:12)"});
        let shown = show_action(&v, false).unwrap();
        assert!(
            shown.contains("\ncrashed: com.example stopped during this action: java.lang.IllegalStateException: boom at com.example.Main.onClick(Main.kt:12)\nhint: `phonedriver logs com.example` prints its last log lines"),
            "{shown}"
        );
    }

    #[test]
    fn a_crash_on_a_simulator_is_not_told_to_read_logs_it_cannot() {
        let mut v = action(true, "full", "@e1 button \"Apps\"");
        v["observation"]["header"]["device"] =
            unchanged("tapped")["observation"]["header"]["device"].clone();
        v["observation"]["header"]["device"]["id"] = json!("sim:UDID");
        v["crashed"] = json!({"app": "com.example", "what": "exited on SIGTRAP (from the Simulator's log; macOS's report with the function is not written yet)"});
        let shown = show_action(&v, false).unwrap();
        assert!(!shown.contains("phonedriver logs"), "{shown}");
        assert!(
            shown.ends_with("not written yet)\nhint: `phonedriver why --text` names the function once macOS has written the report"),
            "{shown}"
        );
        v["crashed"] = json!({"app": "com.example", "what": "the app's process ended during this step; macOS had written no crash report yet"});
        let shown = show_action(&v, false).unwrap();
        assert!(
            shown.ends_with("names the function once macOS has written the report"),
            "{shown}"
        );
        v["crashed"] =
            json!({"app": "com.example", "what": "EXC_BREAKPOINT (SIGTRAP) in Form.send()"});
        let shown = show_action(&v, false).unwrap();
        assert!(shown.ends_with("in Form.send()"), "{shown}");
    }

    #[test]
    fn a_failed_request_is_printed_under_the_summary_in_place_of_the_missed_tap_hint() {
        let mut v = action(false, "diff", "");
        v["net"] = json!(["POST /api/checkout 422 in 310 ms"]);
        assert_eq!(
            show_action(&v, false).unwrap(),
            "ok tapped @e1 · no change after 400ms\nnet POST /api/checkout 422 in 310 ms"
        );
    }

    #[test]
    fn a_notable_perf_sample_prints_its_line_and_a_quiet_one_prints_nothing() {
        let mut v = action(true, "diff", "");
        v["perf"] =
            json!({"notable": true, "line": "29 frames, 29 janky, 26 slow ui, worst 150 ms"});
        assert!(
            show_action(&v, false)
                .unwrap()
                .contains("\nperf 29 frames, 29 janky, 26 slow ui, worst 150 ms")
        );
        v["perf"] = json!({"notable": false, "line": "12 frames, 0 janky, worst 17 ms"});
        assert!(!show_action(&v, false).unwrap().contains("perf "));
    }

    #[test]
    fn perf_prints_the_notable_actions_of_the_session_and_says_when_none_was_measured() {
        let none = show_perf(&json!({"measured": 0, "unmeasured": 2, "notable": []}));
        assert!(
            none.starts_with("perf no action measured yet (2 could not be read)"),
            "{none}"
        );
        let sum = show_perf(&json!({
            "measured": 14, "unmeasured": 0, "worst_ms": 150, "worst_step": 7,
            "mem_first_mb": 108, "mem_last_mb": 131,
            "notable": [{"step": 7, "did": "tapped \"Jank\"", "line": "29 frames, 26 slow ui"}]
        }));
        assert_eq!(
            sum,
            "perf 14 actions measured, 1 notable\n  step 7 tapped \"Jank\": 29 frames, 26 slow ui\nmemory 108 to 131 MB over the session, worst frame 150 ms (step 7)"
        );
        let one = show_perf(&json!({"measured": 1, "unmeasured": 0, "notable": []}));
        assert_eq!(one, "perf 1 action measured, 0 notable");
    }

    #[test]
    fn perf_and_drain_say_what_a_device_does_not_read() {
        let sum = show_perf(&json!({
            "measured": 2, "unmeasured": 0, "notable": [],
            "frames_unread": "this device keeps no frame times per app"
        }));
        assert_eq!(
            sum,
            "perf 2 actions measured, 0 notable\nframe times: this device keeps no frame times per app"
        );
        assert_eq!(
            show_drain(&json!({"app": "a.b", "begun": true, "pid": 41, "wake_locks": null})),
            "drain a.b baseline kept (process 41)"
        );
        assert_eq!(
            show_drain(&json!({"app": "a.b", "begun": true, "pid": null, "wake_locks": null})),
            "drain a.b baseline kept (not running now)"
        );
        assert_eq!(
            show_drain(&json!({"app": "a.b", "begun": true, "uid": 10234, "wake_locks": 1})),
            "drain a.b baseline kept (uid 10234, 1 wake locks held now)"
        );
    }

    #[test]
    fn storage_prints_the_baseline_then_the_changes_and_says_when_a_database_was_not_read() {
        let begun = show_storage(
            &json!({"app": "a.b", "begun": true, "preferences": 3, "files": 2, "tables": 1, "unread_databases": []}),
        );
        assert_eq!(
            begun,
            "storage a.b baseline kept: 3 preference entries, 2 files, 1 tables"
        );
        let none = show_storage(
            &json!({"app": "a.b", "changes": [], "unread_databases": ["databases/x.db"]}),
        );
        assert_eq!(
            none,
            "storage a.b no change since the baseline\nno sqlite3 on this device, so its tables are not read: databases/x.db (file sizes only)"
        );
        let two = show_storage(
            &json!({"app": "a.b", "changes": ["pref s k: 1 -> 2", "file f: removed"], "unread_databases": []}),
        );
        assert_eq!(
            two,
            "storage a.b 2 changes since the baseline\npref s k: 1 -> 2\nfile f: removed"
        );
    }

    #[test]
    fn routes_lists_the_links_and_entries_and_the_fuzzer_names_each_crash() {
        let listed = show_routes(&json!({
            "app": "a.b",
            "links": [{"address": "a.b://tab/*", "activity": ".Main"}],
            "entries": [{"kind": "activity", "name": "a.b/.Main", "answers": ["android.intent.action.MAIN"]}]
        }));
        assert_eq!(
            listed,
            "routes a.b: 1 link, 1 entry point\nlink a.b://tab/*  .Main\nentry activity a.b/.Main answers android.intent.action.MAIN"
        );
        let fuzzed = show_routes(&json!({
            "app": "a.b", "links": 3, "inputs": 54, "seconds": 71, "cut": false,
            "crashes": ["crash a.b://product/abc: java.lang.NumberFormatException (+5 more inputs, same exception)"]
        }));
        assert_eq!(
            fuzzed,
            "routes a.b fuzzed 3 links with 54 inputs in 71 s: 1 crash\ncrash a.b://product/abc: java.lang.NumberFormatException (+5 more inputs, same exception)"
        );
        let clean = show_routes(
            &json!({"app": "a.b", "links": 2, "inputs": 36, "seconds": 50, "cut": false, "crashes": []}),
        );
        assert!(clean.ends_with("no crash"), "{clean}");
    }

    #[test]
    fn record_prints_where_it_writes_then_the_finished_file() {
        assert_eq!(
            show_record(&json!({"path": "/t/a.mp4"})),
            "recording the screen to /t/a.mp4; `phonedriver record stop` ends it"
        );
        assert_eq!(
            show_record(&json!({
                "path": "/t/a.mp4", "ms": 12340, "frames": 345, "width": 1080, "height": 2424,
                "bytes": 2_140_000, "steps": 4, "steps_path": "/t/a.mp4.steps.jsonl",
                "early": "the screen changed size or turned"
            })),
            "/t/a.mp4\n12.3 s, 1080x2424, 345 frames, 2.1 MB\nsteps: 4 with their times in /t/a.mp4.steps.jsonl\nended early: the screen changed size or turned"
        );
        assert_eq!(
            show_record(&json!({
                "path": "/t/a.mp4", "ms": 900, "frames": 3, "width": 360, "height": 800,
                "bytes": 41_200, "steps": 0
            })),
            "/t/a.mp4\n0.9 s, 360x800, 3 frames, 42 kB"
        );
    }

    #[test]
    fn logs_with_nothing_to_show_says_so() {
        let shown = show_logs(
            &json!({"app": "com.example", "output": "", "omitted": 0, "crash": null}),
            60,
        );
        assert_eq!(shown, "no log lines from com.example in the last 60 s");
        let shown = show_logs(
            &json!({"app": "com.example", "output": "a\nb", "omitted": 3, "crash": null}),
            60,
        );
        assert_eq!(
            shown,
            "… 3 earlier lines (narrow them with grep, or set head to 0 for all)\na\nb"
        );
    }

    #[test]
    fn devices_with_nothing_connected_says_so_and_what_to_do() {
        let shown = device_table(&json!([]), None);
        assert!(shown.starts_with("no devices"), "{shown}");
        let off = json!({"off": [
            {"id": "sim:C", "model": "iPhone 16", "os": "iOS 26.5"},
            {"id": "sim:A", "model": "iPad", "os": "iOS 18.6"}]});
        assert_eq!(
            no_devices(&off),
            "no devices\ncan be started: iPhone 16 (iOS 26.5), iPad (iOS 18.6)\nhint: Start one with `phonedriver boot <name>`."
        );
        assert_eq!(no_devices(&json!({"off": []})), shown);
        assert_eq!(
            show_boot(&off),
            "ID     MODEL      OS\nsim:C  iPhone 16  iOS 26.5\nsim:A  iPad       iOS 18.6"
        );
        assert_eq!(
            show_boot(&json!({"off": []})),
            "nothing to start\nhint: `boot` starts iOS simulators and Android virtual devices that are off. Create one in Xcode or Android Studio."
        );
        assert_eq!(
            show_boot(&json!({"id": "sim:C", "model": "iPhone 16", "os": "iOS 26.5"})),
            "booted sim:C · iPhone 16 · iOS 26.5"
        );
        assert_eq!(
            show_boot(
                &json!({"id": "sim:C", "model": "iPhone 16", "os": "iOS 26.5", "already": true})
            ),
            "already on: sim:C · iPhone 16 · iOS 26.5"
        );
        assert!(shown.contains("hint: Connect a device"), "{shown}");
        assert!(shown.contains("phonedriver doctor"), "{shown}");
    }

    #[test]
    fn devices_names_the_default_device_when_one_is_set() {
        let table = "ID\nandroid:a".to_string();
        let listed = ["android:a"];
        assert!(
            with_default_device(table.clone(), Some("android:a"), &listed)
                .unwrap()
                .ends_with("default device: android:a (used when `device` is omitted)")
        );
        assert!(
            with_default_device(table.clone(), Some("a"), &listed)
                .unwrap()
                .ends_with("default device: a (used when `device` is omitted)")
        );
        assert_eq!(
            with_default_device(table.clone(), None, &listed).unwrap(),
            table
        );
    }

    #[test]
    fn devices_asked_by_the_name_of_another_connection_of_a_phone_finds_it() {
        let devices = json!([
            {"id": "android:emulator-5558", "also": ["127.0.0.1:5559"]},
            {"id": "android:R5CT", "over": "192.168.1.20:5555"},
        ]);
        let listed = listed_names(&devices);
        let listed: Vec<&str> = listed.iter().map(String::as_str).collect();
        let asked = |id| with_default_device("table".into(), Some(id), &listed);
        for id in [
            "emulator-5558",
            "127.0.0.1:5559",
            "android:127.0.0.1:5559",
            "192.168.1.20:5555",
        ] {
            assert!(asked(id).is_ok(), "{id}: {:?}", asked(id));
        }
        assert!(asked("127.0.0.1:5561").is_err());
    }

    #[test]
    fn devices_asked_for_one_that_is_not_connected_says_so_and_lists_no_other() {
        let table = "ID\nsim:S  iPhone".to_string();
        let refused = with_default_device(table, Some("ios:00008110-ABC"), &["sim:S"]).unwrap_err();
        assert_eq!(refused.exit_code(), 4);
        assert!(
            refused
                .hint()
                .is_some_and(|h| h.contains("phonedriver devices"))
        );
        let said = refused.message();
        assert!(
            said.starts_with("device ios:00008110-ABC is not connected"),
            "{said}"
        );
        assert!(
            !said.contains("sim:S") && !said.contains("iPhone"),
            "{said}"
        );
    }

    #[test]
    fn fork_replies_say_what_was_made_what_exists_and_what_was_removed() {
        let made = json!({"of": "sim:S", "of_model": "iPhone 17", "ms": 6140, "forks": [
            {"id": "sim:A", "model": "iPhone 17 (fork 1)", "os": "iOS 26.5"},
            {"id": "sim:B", "model": "iPhone 17 (fork 2)", "os": "iOS 26.5"}]});
        assert_eq!(
            show_fork("fork", &made),
            "ok forked iPhone 17 into 2 · 6.1 s\nsim:A  iPhone 17 (fork 1)  booted\nsim:B  iPhone 17 (fork 2)  booted"
        );
        let listed = json!({"forks": [
            {"id": "sim:A", "model": "iPhone 17 (fork 1)", "of": "sim:S", "state": "booted", "leased_by": "agent1"},
            {"id": "sim:B", "model": "iPhone 17 (fork 2)", "of": "sim:S", "state": "off", "leased_by": null}]});
        assert_eq!(
            show_fork("fork_list", &listed),
            "sim:A  iPhone 17 (fork 1)  of sim:S  booted  held by agent1\nsim:B  iPhone 17 (fork 2)  of sim:S  off"
        );
        assert_eq!(show_fork("fork_list", &json!({"forks": []})), "no forks");
        assert_eq!(
            show_fork("fork_rm", &json!({"removed": ["sim:A"]})),
            "ok removed sim:A"
        );
        assert_eq!(
            show_fork("fork_rm", &json!({"removed": ["sim:A", "sim:B"]})),
            "ok removed 2 forks\nsim:A\nsim:B"
        );
    }

    #[test]
    fn a_set_line_is_one_step_with_a_field_for_each_pair_split_at_its_first_equals() {
        let step = parse_step_line(r#"set "Name=Ada Lovelace" "Query=a=b" @e5=on"#).unwrap();
        assert_eq!(
            step,
            json!({"kind": "set", "fields": [
                {"field": {"text": "Name"}, "value": "Ada Lovelace"},
                {"field": {"text": "Query"}, "value": "a=b"},
                {"field": {"ref": "e5"}, "value": "on"},
            ]})
        );
        assert!(
            parse_step_line("set Name")
                .unwrap_err()
                .contains("not `field=value`")
        );
        assert!(
            parse_step_line("set 10,20=on")
                .unwrap_err()
                .contains("point")
        );
        assert!(
            parse_step_line("set --secret Password")
                .unwrap_err()
                .contains("on its own")
        );
    }

    #[test]
    fn a_batch_that_ends_on_a_step_that_does_not_act_says_nothing_of_settling() {
        let read = |kind: &str, settle_ms: u32| {
            json!({"ok": true, "settled": false, "settle_ms": settle_ms, "changed": false,
                "observation": {"header": {}, "text": "", "kind": kind, "changed": false,
                    "settled": false, "settle_ms": settle_ms, "loading": false},
                "steps": [{"summary": "asserted text \"Cart\""}]})
        };
        let head = |reply: Value| {
            let shown = show_batch(&reply, false, 1, &Earlier::default()).unwrap();
            shown.lines().next().unwrap_or_default().to_string()
        };
        assert_eq!(head(read("diff", 0)), "ok 1 step");
        assert_eq!(head(read("full", 0)), "ok 1 step · new screen");
        assert_eq!(
            head(read("diff", 3000)),
            "ok 1 step · not settled after 3000ms"
        );
    }

    #[test]
    fn a_set_whose_only_changes_are_its_fields_does_not_say_no_element_changed() {
        let done = json!({"ok": true, "settled": true, "settle_ms": 400, "changed": true,
            "observation": {"header": {}, "text": "", "kind": "diff", "changed": true,
                "settled": true, "settle_ms": 400, "loading": false},
            "steps": [{"summary": "set 2 fields · 1 already", "fields": [
                {"field": "\"Name\"", "shows": "Ada", "already": true},
                {"field": "\"Volume\"", "shows": "70%"}]}]});
        assert_eq!(
            show_batch(&done, false, 1, &Earlier::default()).unwrap(),
            "ok set 2 fields · 1 already\n= \"Name\" Ada\n✓ \"Volume\" 70%"
        );
        let unchanged = json!({"ok": true, "settled": true, "settle_ms": 400, "changed": true,
            "observation": {"header": {}, "text": "", "kind": "diff", "changed": true,
                "settled": true, "settle_ms": 400, "loading": false},
            "steps": [{"summary": "set 1 field · 1 already", "fields": [
                {"field": "\"Name\"", "shows": "Ada", "already": true}]}]});
        assert!(
            show_batch(&unchanged, false, 1, &Earlier::default())
                .unwrap()
                .starts_with("ok set 1 field · 1 already · no element changed"),
        );
    }

    #[test]
    fn a_set_prints_a_receipt_a_line_and_a_stopped_one_says_where_and_what_was_not_tried() {
        let done = json!({"ok": true, "settled": true, "settle_ms": 300, "changed": true,
            "observation": {"header": {}, "text": "~ @e9 button \"Save\" enabled", "kind": "diff", "changed": true,
                "settled": true, "settle_ms": 300, "loading": false},
            "steps": [{"summary": "set 2 fields · 1 already", "fields": [
                {"field": "\"Name\"", "shows": "Ada"},
                {"field": "\"Dark theme\"", "shows": "on", "already": true}]}]});
        let text = show_batch(&done, false, 1, &Earlier::default()).unwrap();
        assert_eq!(
            text,
            "ok set 2 fields · 1 already\n✓ \"Name\" Ada\n= \"Dark theme\" on\n~ @e9 button \"Save\" enabled"
        );
        let in_a_batch = show_batch(&done, false, 2, &Earlier::default()).unwrap();
        assert!(
            in_a_batch.contains(
                "\n1. set 2 fields · 1 already\n   ✓ \"Name\" Ada\n   = \"Dark theme\" on"
            ),
            "{in_a_batch}"
        );
        let stopped = json!({"ok": false, "settled": true, "settle_ms": 0, "changed": true,
            "observation": {"header": {}, "text": "", "kind": "diff", "changed": true, "settled": true,
                "settle_ms": 0, "loading": false},
            "steps": [],
            "failed": {"step": 1,
                "error": {"code": -32007, "message": "no element matches \"Date\"", "data": {"hint": "Use one of these instead: @e4"}},
                "set": {"done": [{"field": "\"Name\"", "shows": "Ada"}], "field": "\"Date\"",
                    "not_tried": ["\"Volume\"", "\"Plan\""]}}});
        let Err(Failure::Rpc(e)) = show_batch(&stopped, false, 1, &Earlier::default()) else {
            panic!("a stopped set is a failure")
        };
        assert_eq!(e.code, -32007);
        assert_eq!(
            e.message,
            "set stopped at field 2 of 4, \"Date\": no element matches \"Date\"\n✓ \"Name\" Ada\nnot tried: \"Volume\", \"Plan\""
        );
        assert_eq!(e.data["step"], 1);
    }

    #[test]
    fn a_batch_prints_each_steps_crash_under_it_and_does_not_repeat_a_steps_not_responding() {
        let done = json!({"ok": true, "settled": true, "settle_ms": 300, "changed": true,
            "observation": {"header": {}, "text": "", "kind": "full", "changed": true,
                "settled": true, "settle_ms": 300, "loading": false},
            "steps": [
                {"summary": "tapped @e1 \"Send\"", "crashed": {"app": "com.example", "what": "boom"}},
                {"summary": "tapped @e2 \"Go\" · not responding: waited", "crashed":
                    {"app": "com.example", "what": "waited", "not_responding": true}},
                {"summary": "pressed back"}]});
        assert_eq!(
            show_batch(&done, false, 3, &Earlier::default()).unwrap(),
            "ok 3 steps · new screen\n1. tapped @e1 \"Send\"\n   crashed: com.example stopped during this action: boom\n   hint: `phonedriver logs com.example` prints its last log lines\n2. tapped @e2 \"Go\" · not responding: waited\n3. pressed back"
        );
        let failed = Failure::Rpc(crate::daemon::rpc::RpcError::new(
            -32007,
            "no element matches \"Send\"",
            json!({"fault": {"app": "com.example", "what": "boom", "earlier": true}}),
        ));
        assert_eq!(
            failed.fault().unwrap(),
            "crashed: com.example stopped before this action, and no reply has said so: boom\nhint: `phonedriver logs com.example` prints its last log lines"
        );
    }
}
