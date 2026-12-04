use super::*;

pub(super) const DIRECTIONS: [&str; 4] = ["up", "down", "left", "right"];

/// The verbs 0.2.0 folded into others (decision D1111), and the words that run them now.
const FOLDED: &[(&str, &[&str])] = &[
    ("pair", &["wifi", "pair"]),
    ("untether", &["wifi", "untether"]),
    ("compare", &["screenshot", "--compare"]),
    ("network", &["sensor", "network"]),
    ("location", &["sensor", "location"]),
    ("camera", &["sensor", "camera"]),
    ("rewind", &["checkpoint", "rewind"]),
    ("why", &["bug"]),
    ("i18n", &["matrix", "--text"]),
    ("shot", &["store-shots", "mark"]),
    ("up", &["farm", "up"]),
    ("down", &["farm", "down"]),
    ("status", &["farm", "status"]),
];

/// A command line that names a folded verb, as the verb that does it now, with a note on stderr, so a 0.1 script keeps
/// working while `--help` lists only the new verb (decision D1168). Any other command line is returned as it is.
pub fn forwarded(args: impl IntoIterator<Item = std::ffi::OsString>) -> Vec<std::ffi::OsString> {
    use clap::error::{ContextKind, ContextValue, ErrorKind};
    let mut args: Vec<std::ffi::OsString> = args.into_iter().collect();
    let folded = |a: &std::ffi::OsString| {
        a.to_str()
            .is_some_and(|a| a == "wifi" || FOLDED.iter().any(|(old, _)| *old == a))
    };
    if !args.iter().skip(1).any(folded) {
        return args;
    }
    let Err(e) = command().try_get_matches_from(&args) else {
        return args;
    };
    let Some(ContextValue::String(word)) = e.get(ContextKind::InvalidSubcommand).cloned() else {
        return args;
    };
    if e.kind() != ErrorKind::InvalidSubcommand {
        return args;
    }
    let Some(at) = args
        .iter()
        .skip(1)
        .position(|a| a.to_str() == Some(word.as_str()))
        .map(|i| i + 1)
    else {
        return args;
    };
    if word == "wifi" && args[at - 1].to_str() == Some("ios") {
        args.remove(at - 1);
        eprintln!("note: `phonedriver ios wifi` is now `phonedriver wifi`");
        return args;
    }
    let Some((_, now)) = FOLDED.iter().find(|(old, _)| *old == word) else {
        return args;
    };
    let mut now: Vec<&str> = now.to_vec();
    match word.as_str() {
        "why" if !args[at..].iter().any(|a| a.to_str() == Some("--text")) => now.push("--html"),
        "compare" => {
            for a in &mut args[at..] {
                let image = a.to_str().and_then(|a| {
                    (a == "--image" || a.starts_with("--image="))
                        .then(|| a.replacen("--image", "--diff-image", 1))
                });
                if let Some(image) = image {
                    *a = image.into();
                }
            }
        }
        _ => {}
    }
    eprintln!(
        "note: `phonedriver {word}` is now `phonedriver {}`",
        now.join(" ")
    );
    args.splice(at..=at, now.into_iter().map(Into::into));
    args
}

#[derive(Subcommand, Clone)]
pub(crate) enum Verb {
    /// List devices, tier, capabilities and leases. `(default)` marks the one `start` saved, which a command that
    /// names no device takes when several are connected.
    Devices,
    /// Start an iOS simulator or an Android virtual device that is off, by name or id. Without a name, list the
    /// ones that can be started.
    Boot(BootVerb),
    /// Copy an iOS Simulator or an Android emulator into `-n` devices of their own, so that many agents start from
    /// one state: `phonedriver fork "iPhone 17" -n 4`, `phonedriver fork avd:Pixel_API_37 -n 2`. A Simulator copy is
    /// booted with no window and holds the source's apps, data and sign-ins, and is only consistent from a Simulator
    /// that is shut down; `--stop` shuts a running one down for the copy and starts it again. An emulator copy is its
    /// AVD started read-only, best forked while the AVD is off: it holds what the AVD's disks hold and writes nothing
    /// back. `fork list` shows the forks and what each came from; `fork rm <id>...` or `fork rm --all` deletes forks,
    /// never any other device.
    Fork(ForkVerb),
    /// Save a moment under a name (`checkpoint <name>` or `checkpoint save <name>`), put one back (`checkpoint rewind
    /// <name>`), or list (`checkpoint list`) or delete (`checkpoint rm <name>`) the saved ones.
    /// `phonedriver checkpoint signed-in --app Shop` saves that app's data: the app is stopped while its data is
    /// copied, then started again. Without `--app`, an Android emulator saves its whole state (disk, memory and
    /// running apps), and any other device the data of the app in front. A rewind replaces an app's data and starts
    /// the app on its first screen, or an emulator's whole state, and the screen is the saved one: what is there now
    /// is gone. On a phone only an app phonedriver installed is touched.
    Checkpoint(CheckpointVerb),
    /// Print what is on screen, or what changed since the last observation.
    Snapshot(SnapshotVerb),
    /// Save a screenshot at one pixel per point and print its path.
    Screenshot(ScreenshotVerb),
    /// Tap `@ref`, `#id`, `x,y` in points, or the element with this text.
    Tap(TapVerb),
    /// Press at `from`, hold, drag to `to` and lift: reorder a list, move an item, drag a handle. Targets are `@ref`, `x,y` or text.
    Drag(DragVerb),
    /// Two fingers: `out` spreads them to zoom in, `in` closes them to zoom out. At the screen's center, or at `--at`.
    Pinch(PinchVerb),
    /// Open an app by name or package and show its first screen.
    Launch(LaunchVerb),
    /// Open a web link or deep link in the app that handles it.
    Open(OpenVerb),
    /// List the apps that can be launched, or `install <path>`, `stop`, `clear` (data) or `uninstall` one by name or id,
    /// or `grant` or `revoke` its permissions: `phonedriver apps revoke Maps location`, or `notify` it: send it a push
    /// notification to test how it handles one (the iOS Simulator only):
    /// `phonedriver apps notify Mail '{"aps":{"alert":"Hi"}}'` or `--file payload.json`.
    /// On a physical device `clear`, `uninstall`, `grant` and `revoke` only touch apps phonedriver installed, and the
    /// packages in `PHONEDRIVER_APPS_UNDER_TEST` (a comma list the daemon reads when it starts).
    Apps(AppsVerb),
    /// Drag from the middle of the screen, or of `--from`, the way a finger does.
    Swipe(SwipeVerb),
    /// Scroll the content so more of it shows in `direction`, or until `--until` text shows.
    Scroll(ScrollVerb),
    /// The file and line of the app's code that made an element: `phonedriver where @e12`. A Flutter or React Native
    /// debug build gives them, as does an Android app's layout view; others answer what is missing.
    Where(WhereVerb),
    /// List the elements whose text contains this text, in any case.
    Find(FindVerb),
    /// Type text into a field. With `--into` the text replaces what the field holds. Secrets come from stdin or PHONEDRIVER_SECRET, never from arguments.
    Type(TypeVerb),
    /// Put each field of a form in the state its value names, in order, and read each back. Stops at the first field
    /// that fails; the ones before it stay set. A field that already holds its value is not touched.
    #[command(after_help = SET_VALUES)]
    Set(SetVerb),
    /// Empty a text field: `@ref`, `x,y` or the field's text.
    Clear(ClearVerb),
    /// Run a command in the device's shell (Android: the agent's shell, no `adb` spawn, or `emu <command>` for an
    /// emulator's console; Simulator: `simctl <subcommand> ...` with the device filled in, and programs only with
    /// PHONEDRIVER_HOST_SHELL=1). Prints the exit code, trimmed output, and what changed on
    /// screen. Secrets come from stdin or PHONEDRIVER_SECRET.
    Shell(ShellVerb),
    /// Save what this session has done so far as a steps file that `replay` runs again with no model. The
    /// session's list of steps starts again empty. Saved as `paths/<app id>/<name>.steps` the run is a path of that
    /// app: it ends by waiting for the screen it arrived on, `launch` names it, and a replay answers with the screen.
    Save(SaveVerb),
    /// Run a steps file from `save`, in order, with no model. It stops at the first step that fails, or that
    /// changes nothing where it changed the screen when saved, prints the screen and says how to go on.
    Replay(ReplayVerb),
    /// Watch a built app and land back on the screen being worked on after each build: once the file stops
    /// changing, install it, start it, go down the saved path to that screen (`paths/<app id>/<NAME>.steps`, as
    /// `launch --path` takes it) and print what changed there since the last arrival. A crash on the way prints its
    /// first frame in the app's code; a step that finds nothing prints the screen it met. Stop it with Ctrl-C.
    Dev(DevVerb),
    /// Watch a person do a flow on the phone once and save it as a steps file that `replay` runs with no model.
    /// Each touch prints as the step it became, named by what was under the finger; typed text becomes a blank with
    /// what was typed as its example, and a password a secret the replay reads from its environment. Enter here,
    /// `teach --stop` from another shell, or the live page's button ends it.
    Teach(TeachVerb),
    /// Record the screen to an MP4 file (Android and the iOS Simulator): `record start`, the actions to show, then `record stop`, which
    /// prints the file and, beside it, a `.steps.jsonl` file of the actions done meanwhile with their times.
    Record(RecordVerb),
    /// Experimental. Dress the status bar for a recording (Android and the iOS Simulator): `demo on` shows 9:41, a full
    /// battery and full signal, and no notification icons; `demo off` puts back each value it changed; `demo` alone
    /// says which it is.
    Demo(DemoVerb),
    /// Pin the environment a run depends on (Android emulators and the iOS Simulator): `env set locale=de-DE clock=24
    /// font=1.3 theme=dark time=9:41 battery=15 wifi=off demo=on`, and on Android `tz` and `animations` too, pins
    /// each and writes down what it was, `env restore` puts
    /// it all back, and `env` alone says what is pinned. `--from run.env` reads the pairs from a file and `--save
    /// run.env` writes them to one; `replay run.steps` pins the `run.env` beside the steps, and puts it back
    /// afterwards, also when the run fails or the daemon dies.
    Env(EnvVerb),
    /// Run a saved run under every combination of settings and say which runs failed and where:
    /// `phonedriver matrix checkout.steps --locale en-US,de-DE --theme light,dark --font 1,1.3`. Each run pins its
    /// values (`env`), replays, and puts them back, on one device after another, or on several at once with
    /// `--on a,b,c`. A failed run keeps a screenshot in the folder `--out` names (`matrix-<name>`). With `--text`
    /// the screen after each step is also checked for text cut short on screen and, across `--locale`s, for text
    /// that did not change with the language (the first locale is the one to compare with): `phonedriver matrix
    /// checkout.steps --locale en-US,de-DE,ja-JP --text` is the translation check.
    Matrix(MatrixVerb),
    /// Play one saved run on an old and a new build of its app, in turns on one Android emulator or iOS Simulator,
    /// and say what differs: `phonedriver diff-builds checkout.steps --old old.apk --new new.apk`. After each step it
    /// compares what the screen says, its pixels, the time the step took to settle and the audit's findings, and at
    /// the end the app's memory. The file starts with `launch <app> --restart`. The app is removed and installed
    /// before every run, with its data. Exits 0 when nothing differs and 1 when something does, and writes
    /// `report.html`, `report.json`, and `summary.md` with a `step-<n>.png` of both screens for a pull request.
    DiffBuilds(DiffBuildsVerb),
    /// The pictures an app store asks for: `store-shots mark home` marks this moment of the session, and the run
    /// `save` writes keeps it as a `shot "home"` step; `store-shots run checkout.steps --sizes
    /// android-phone,android-tablet-10 --locales en-US,de-DE` takes the pictures at each marked step.
    StoreShots(StoreShotsVerb),
    /// Print the last log lines of the app in front, or of the named app, and its last crash (Android).
    Logs(LogsVerb),
    /// What the device senses: what its camera sees (`sensor camera`), where it is (`sensor location`) and the
    /// network it is on (`sensor network`).
    Sensor(SensorVerb),
    /// List the notifications the device is showing, newest first: app, title, text and age, without opening the
    /// shade (Android and the iOS Simulator).
    Notifications(NotificationsVerb),
    /// Print the web page in front as text, whole, without scrolling (Android: Chrome, and the web views of debug builds).
    Page(PageVerb),
    /// A system setting without its screen (Android 17): `setting find dark` lists keys and what each accepts
    /// (`find "dark theme|media volume"` runs several searches), `setting get <key>` reads one,
    /// `setting set <key> <value> [<key> <value>...]` writes and prints the values afterwards,
    /// `setting open <screen key>` shows a settings screen, and `setting restore [<key>...]` writes back what the
    /// keys (all of them without one) were before phonedriver first changed them on this device.
    Setting(SettingVerb),
    /// Copy one file to or from the device, or list what is there (Android). `files push cat.jpg` sends that file of
    /// the folder `PHONEDRIVER_FILES` names to the device's Pictures (pictures and videos) or Download folder;
    /// `files pull Download/report.pdf` brings a file under Download, Pictures or DCIM into that folder; `files list`
    /// prints the newest files of those three folders, and `files list DCIM/Camera` more of one. A transfer prints
    /// where the file is now, its size and its SHA-256, and a listing a path, a size and an age a file, never
    /// contents. Nothing is replaced on either side, a file is 64 MiB at most, and on a physical device each
    /// transfer and a listing need the human's approval.
    Files(FilesVerb),
    /// Print the device clipboard, or set it with `clipboard set <text>`.
    Clipboard(ClipboardVerb),
    /// Press a button or key: home, back, recents, notifications, lock, volume-up, volume-down, enter, hide-keyboard.
    /// `landscape` turns the screen on its side and `portrait` upright (on Android auto-rotate goes off).
    /// On an Android emulator, `fingerprint` touches the fingerprint sensor with the enrolled finger and
    /// `wrong-fingerprint` with another. On an iOS Simulator they show Face ID a face that matches or one that
    /// does not.
    Press(PressVerb),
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
    Wait(WaitVerb),
    /// Read the value the screen shows for a text or `@ref` (`check Total` prints `"Total" = "€24.99"`), and fail
    /// when it is not `--equals`. It touches nothing; as a step of a batch or a saved run it stops a run whose
    /// screen shows another value.
    Check(CheckVerb),
    /// Run steps in order and print one diff at the end; stops at the first step that fails. Each step is a
    /// command line in quotes, such as `batch "tap @e3" "type hello --submit" "press enter"`.
    Batch(BatchVerb),
    /// Standing orders for this session: what to do about interruptions you know are coming. `expect
    /// 'dismiss:"No thanks"' alerts:deny` sets them, `expect` lists them, `expect --clear` removes them. They apply to
    /// every action and are named in its reply.
    Expect(ExpectVerb),
    /// Give a lane of an Android device a user of its own, so one app runs under another account beside the main one. `release`
    /// removes it.
    Profile(ProfileVerb),
    /// Give up this session's lease on the device.
    Release,
    /// Let the agent use the device again after the person stopped it (Volume Down twice on the phone, or Stop on the
    /// live page). Run it only on the person's word: in their terminal, or as their agent once they said to go on.
    Resume,

    /// Write a bug report from the device's last calls as one HTML page: the screen's video to scrub, each call with
    /// its reply and where it touched, the screen now with the code line behind each element, the requests that failed
    /// and the steps that replay the run (`phonedriver replay <file>`, from the app's last launch with `--restart`).
    /// The steps file goes beside the page. Nothing is sent anywhere.
    Bug(BugVerb),
    /// Run the daemon in the foreground or detached; `daemon stop` ends the running one.
    Daemon(DaemonVerb),
    /// The hosts of phonedriver.toml, whose devices work like local ones (`--device host/android:emulator-5554`):
    /// `farm up` connects, `farm down` closes the links, `farm status` shows each host.
    Farm(FarmVerb),
    /// Check adb, Android devices and their agent, Xcode, booted simulators and their runners, attached iPhones, and the daemon socket; each line says ok, warn or fail, with a fix. Emulators and Simulators that no live session holds are probed; a physical phone or tablet, or a device another session holds, is listed and left alone. With `--device`, only that device is probed.
    Doctor(DoctorVerb),
    /// Reach a phone without its cable: `wifi pair` and `wifi untether` for an Android phone, `wifi on` and `wifi off`
    /// for an iPhone or iPad.
    Wifi(WifiVerb),
    /// Add phonedriver to every agent on this machine, then check the devices.
    ///
    /// Claude Code and Codex are asked with their own `mcp add`; Cursor, VS Code and Gemini CLI get the entry in their JSON file. An agent that already has it is left as it is. Run through `npx phonedriver init` the entry is `npx -y phonedriver mcp`, otherwise this binary.
    Init(InitVerb),
    /// From nothing to a phone that answers, in one command.
    ///
    /// Finds the connected devices; with none, starts the one `boot` lists first (a Simulator on a Mac, an Android virtual device elsewhere). Then the checks of `doctor`, the agents of `init`, and one snapshot. Anything that downloads, pairs, signs or changes a setting is asked first, with a default of no; without a terminal nothing is asked and `start` stops at the first question, naming the command that answers it.
    Start(StartVerb),
    /// Serve one page on this machine only, where you watch every phone as an agent drives it.
    ///
    /// Prints an address with a key in it; open that address in a browser on this machine. Nothing else on this machine or the network can use the page.
    Live(LiveVerb),
    /// Serve the tools over MCP on stdio.
    Mcp,
    /// Serve an app's saved runs as MCP tools on stdio, beside the ordinary ones: each `paths/<APP>/<name>.steps`
    /// in this folder is a tool `name` whose arguments are the run's blanks (experimental).
    Expose(ExposeVerb),
    /// Print SKILL.md, the instructions an agent reads before it uses phonedriver.
    Skill,
    /// Prepare a physical iOS device: `setup` checks the signing team, pairing, Developer Mode and the developer disk image; `register` adds a new device to the team. `phonedriver wifi on` drops the cable.
    Ios(IosVerb),
    /// Hold the screen to a condition and fail, naming what it shows instead, when it does not meet it: `assert text
    /// "Order placed"`, `no-text "Error"`, `value Total "€24.99"`, `screen "Cart"`, `pixels home.png`, `audit`, `net
    /// clean`, `net seen "/api/cart"`, `perf "jank<=5" "mem_mb<=250"` or `storage clean`. It touches nothing; saved
    /// with the run, `replay` holds each step to it.
    Assert(AssertVerb),
    /// Print the version.
    Version,
    /// List the links an app answers (each is an address `open` takes, `*` where any path fits) and the components
    /// that answer an intent filter (Android, or the schemes of an iOS Simulator app's Info.plist). With `--fuzz`, send
    /// each link a fixed list of awkward inputs one at a time and say which ones crash the app: empty, very long, unicode, percent escapes, `../`, quotes, numbers at
    /// their limits, and missing or repeated query keys. It takes about 1.5 s an input.
    Routes(RoutesVerb),
    /// Say what an app costs the battery: the wake locks it holds, its CPU time and, on a phone that is not charging,
    /// the device's power estimate (Android; on iOS the CPU time only). `--begin` keeps the counters now and `drain` prints the cost since; with no baseline it
    /// sends the app home for `--idle` seconds (60 by default) and prints what it cost there.
    Drain(DrainVerb),
    /// Say what an app changed on disk: its preferences, files and SQLite tables (an Android debuggable app or
    /// emulator, or an iOS Simulator). `--begin` keeps the app's data as it is now; without it the changes since are printed. Values that
    /// look like secrets are shown as `•••` and their length. Nothing is written to this computer.
    Storage(StorageVerb),
    /// Print what the actions of this session cost the app in front: frames drawn, janky frames, the worst frame and
    /// memory, for the actions run under `--expect perf` (Android; on iOS the memory only). A reply names an action only
    /// when it was notable.
    Perf,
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
}

#[derive(Subcommand, Clone)]
pub(crate) enum SensorCommand {
    /// Put a picture in front of an Android emulator's camera (an emulator `phonedriver boot` started): `sensor camera
    /// show qr:phonedriver://login/ab12` a QR code, `sensor camera show shot.png` a PNG, `sensor camera show --from <device>` what
    /// another device's screen shows now, and `sensor camera clear` nothing. An app sees it the next time it opens the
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
    /// Put a device somewhere (an Android emulator or phone, an iOS Simulator): `sensor location 37.7749,-122.4194`;
    /// `sensor location walk route.gpx` or `sensor location walk "37.77,-122.41;37.78,-122.40"` walks the places in order, a place
    /// each second, at `--speed` meters a second (default 5), and ends when the walk does; `sensor location clear` lets the
    /// device find its own place again. An app sees it with the location permission the app already has. The
    /// device stays there until `clear`. An iPhone is not built.
    Location {
        /// `latitude,longitude`; `walk` and then a GPX file or places joined by `;`; or `clear`.
        #[arg(allow_hyphen_values = true)]
        args: Vec<String>,
        /// For `walk`: meters a second.
        #[arg(long)]
        speed: Option<f64>,
    },
    /// Print the device's networks: which are up and by what (Wi-Fi, cellular, VPN), the default one, the app and
    /// user ids a VPN carries, DNS, and always-on VPN state (Android). `sensor network offline`, `2g`, `3g`, `lte` or
    /// `lossy` puts an Android emulator on that network until `sensor network clear` (or `full`); `lossy` is 128 kbit/s
    /// up, 384 down and a delay that jumps between 300 and 1500 ms, with no packet lost (the console cannot drop
    /// them). The iOS Simulator and a phone are refused: they use the computer's or their own network.
    Network {
        /// `offline`, `2g`, `3g`, `lte` or `lossy` to put an Android emulator on that network, `clear` or `full` to put
        /// it back.
        profile: Option<String>,
    },
}

#[derive(Subcommand, Clone)]
pub(crate) enum FarmCommand {
    /// Connect to every host in phonedriver.toml and keep the links up, so their devices work like local ones: `--device host/android:emulator-5554`.
    Up {
        /// The file to read, instead of the nearest phonedriver.toml.
        #[arg(long, value_name = "FILE")]
        config: Option<PathBuf>,
    },
    /// Close the links `farm up` made. The daemons on the hosts keep running and end on their own when idle.
    Down,
    /// Show each host of the farm: up or down, its version and devices, and why it is down.
    Status,
}

#[derive(Subcommand, Clone)]
pub(crate) enum WifiCommand {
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
    /// Let an iPhone or iPad answer this computer over Wi-Fi, so the cable can come off.
    ///
    /// Needs the device on the cable once. It sets the switch Finder shows as "Show this iPhone when on Wi-Fi". The device then answers only computers it already trusts, on the networks it joins. With more than one device pass `--device ios:<udid>`.
    On,
    /// Stop an iPhone or iPad answering this computer over Wi-Fi.
    Off,
}

#[derive(Subcommand, Clone)]
pub(crate) enum StoreShotsCommand {
    /// Mark this moment of the session as a store screenshot: `store-shots mark home` leaves a `shot "home"` step in
    /// the run that `save` writes. A plain `replay` passes it by; `store-shots run` takes the picture there.
    Mark {
        /// A name for the picture: letters, digits, `-`, `_` and `.`.
        name: String,
    },
    /// Take the pictures at each moment a `shot` step of the saved run marks: `phonedriver store-shots run
    /// checkout.steps --sizes android-phone,android-tablet-10 --locales en-US,de-DE`. Each size and language pins its
    /// environment (`env`: the size on an Android emulator, the language, and the status bar dressed as `demo on`
    /// does), replays, takes the pictures into `--out` (`store-shots-<name>/<size>/<locale>/<shot>.png`), checks each
    /// file's pixel size against the store's, and writes `manifest.json`. An iPhone or iPad is the size of its model:
    /// name that size with `--sizes`. With `--on`, several devices share the sizes and languages and work at once.
    Run {
        /// The steps file.
        file: PathBuf,
        /// Store sizes: iphone-6.9, iphone-6.7, iphone-6.5, iphone-6.3, ipad-13, android-phone, android-tablet-7,
        /// android-tablet-10.
        #[arg(long, value_delimiter = ',')]
        sizes: Vec<String>,
        /// Locales, such as `en-US,de-DE`.
        #[arg(long, value_delimiter = ',')]
        locales: Vec<String>,
        /// Devices to share the sizes and languages, at once: each takes the next one when it is free. An Apple size
        /// goes to a device whose screen is that size, when one is listed.
        #[arg(long, value_delimiter = ',')]
        on: Vec<String>,
        /// Where the pictures and the manifest go.
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// A value for `{{name}}` in the file's text.
        #[arg(long = "var", value_name = "NAME=VALUE", value_parser = parse_var)]
        vars: Vec<(String, String)>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(args: &[&str]) -> Vec<std::ffi::OsString> {
        std::iter::once("phonedriver")
            .chain(args.iter().copied())
            .map(Into::into)
            .collect()
    }

    #[test]
    fn a_folded_verb_runs_as_the_verb_that_does_it_now() {
        let mut cases = vec![
            (&["network"][..], &["sensor", "network"][..]),
            (&["location", "1,2"], &["sensor", "location", "1,2"]),
            (
                &["camera", "show", "qr:x"],
                &["sensor", "camera", "show", "qr:x"],
            ),
            (
                &["--device", "a", "rewind", "home"],
                &["--device", "a", "checkpoint", "rewind", "home"],
            ),
            (&["why", "-o", "a.html"], &["bug", "--html", "-o", "a.html"]),
            (&["why", "--text"], &["bug", "--text"]),
            (
                &["compare", "a.png", "b.png", "--image=c.png"],
                &[
                    "screenshot",
                    "--compare",
                    "a.png",
                    "b.png",
                    "--diff-image=c.png",
                ],
            ),
            (
                &["i18n", "x.steps", "--locales", "en-US,de-DE"],
                &["matrix", "--text", "x.steps", "--locales", "en-US,de-DE"],
            ),
            (&["shot", "home"], &["store-shots", "mark", "home"]),
            (&["up"], &["farm", "up"]),
            (&["down"], &["farm", "down"]),
            (&["status"], &["farm", "status"]),
            (&["ios", "wifi", "on"], &["wifi", "on"]),
        ];
        if cfg!(feature = "android") {
            cases.push((&["pair"], &["wifi", "pair"]));
            cases.push((&["untether"], &["wifi", "untether"]));
        }
        for (old, new) in cases {
            let got = forwarded(line(old));
            assert_eq!(got, line(new), "{old:?}");
            if let Err(e) = command().try_get_matches_from(&got) {
                panic!("{new:?} does not parse: {e}");
            }
        }
        for kept in [
            &["tap", "status"][..],
            &["sensor", "network"],
            &["wifi", "on"],
            &["nonsense"],
        ] {
            assert_eq!(forwarded(line(kept)), line(kept), "{kept:?}");
        }
    }
}
