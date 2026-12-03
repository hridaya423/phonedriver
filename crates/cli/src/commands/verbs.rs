use super::*;

pub(super) const DIRECTIONS: [&str; 4] = ["up", "down", "left", "right"];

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
    /// Save a moment under a name (`checkpoint <name>` or `checkpoint save <name>`), put one back (`checkpoint rewind
    /// <name>`), or list (`checkpoint list`) or delete (`checkpoint rm <name>`) the saved ones.
    /// `phonedriver checkpoint signed-in --app Shop` saves that app's data: the app is stopped while its data is
    /// copied, then started again. Without `--app`, an Android emulator saves its whole state (disk, memory and
    /// running apps), and any other device the data of the app in front. A rewind replaces an app's data and starts
    /// the app on its first screen, or an emulator's whole state, and the screen is the saved one: what is there now
    /// is gone. On a phone only an app phonedriver installed is touched.
    Checkpoint {
        /// A name for the checkpoint (letters, digits, `-`, `_`, `.`), or `save`, `rewind` or `rm` and a name, or
        /// `list`.
        args: Vec<String>,
        /// The app whose data is saved: its name or id.
        #[arg(long)]
        app: Option<String>,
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
        /// Say what changed since this earlier screenshot (PNG), as text, instead of taking a picture: `same`, or the
        /// regions whose pixels differ and the text that differs in them (`~ "Save" → "Saved" at 130,208`), with the
        /// point to tap. With a second file, that file is compared instead of the screen now. Text is read from the
        /// pictures, so it works for any app.
        #[arg(long, num_args = 1..=2, value_names = ["BEFORE", "AFTER"], conflicts_with_all = ["marks", "unlabeled", "unexplained", "within", "output", "file"])]
        compare: Vec<PathBuf>,
        /// With `--compare`: also write the later picture with the changed regions boxed.
        #[arg(long, value_name = "FILE", requires = "compare")]
        diff_image: Option<PathBuf>,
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
    /// Run a saved run under every combination of settings and say which runs failed and where:
    /// `phonedriver matrix checkout.steps --locale en-US,de-DE --theme light,dark --font 1,1.3`. Each run pins its
    /// values (`env`), replays, and puts them back, on one device after another, or on several at once with
    /// `--on a,b,c`. A failed run keeps a screenshot in the folder `--out` names (`matrix-<name>`). With `--text`
    /// the screen after each step is also checked for text cut short on screen and, across `--locale`s, for text
    /// that did not change with the language (the first locale is the one to compare with): `phonedriver matrix
    /// checkout.steps --locale en-US,de-DE,ja-JP --text` is the translation check.
    Matrix {
        /// The steps file.
        file: PathBuf,
        /// Locales, such as `en-US,de-DE,ja-JP`.
        #[arg(long, alias = "locales", value_delimiter = ',')]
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
    /// The pictures an app store asks for: `store-shots mark home` marks this moment of the session, and the run
    /// `save` writes keeps it as a `shot "home"` step; `store-shots run checkout.steps --sizes
    /// android-phone,android-tablet-10 --locales en-US,de-DE` takes the pictures at each marked step.
    StoreShots {
        #[command(subcommand)]
        command: StoreShotsCommand,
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
    /// What the device senses: what its camera sees (`sensor camera`), where it is (`sensor location`) and the
    /// network it is on (`sensor network`).
    Sensor {
        #[command(subcommand)]
        command: SensorCommand,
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

    /// Write a bug report from the device's last minutes: the device and app with its build, the steps and what each
    /// replied, the screen now with the code line behind each element, the requests that failed and a steps file that
    /// replays the run (`phonedriver replay <file>`, from the app's last launch with `--restart`). It is written to a
    /// folder here and sent nowhere.
    Bug {
        /// The folder to write; `bug-<date>-<time>` (UTC) in the current folder by default. With `--html` or `--text`,
        /// the page (`bug-<date>-<time>.html`), whose steps file goes beside it.
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Print the report as Markdown with the steps in it, and write no folder.
        #[arg(long, conflicts_with_all = ["html", "text"])]
        md: bool,
        /// Write one page instead of the folder: the screen's video and each call with its reply, the screen it saw
        /// and where it touched.
        #[arg(long, conflicts_with = "text")]
        html: bool,
        /// Print only the text to paste into an issue and write no page; the steps file it names is written, and
        /// where is said on stderr.
        #[arg(long)]
        text: bool,
        /// Keep only the last N steps in the steps file.
        #[arg(long, value_name = "N", value_parser = at_least_one)]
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
    /// The hosts of phonedriver.toml, whose devices work like local ones (`--device host/android:emulator-5554`):
    /// `farm up` connects, `farm down` closes the links, `farm status` shows each host.
    Farm {
        #[command(subcommand)]
        command: FarmCommand,
    },
    /// Check adb, Android devices and their agent, Xcode, booted simulators and their runners, attached iPhones, and the daemon socket; each line says ok, warn or fail, with a fix. Emulators and Simulators that no live session holds are probed; a physical phone or tablet, or a device another session holds, is listed and left alone. With `--device`, only that device is probed.
    Doctor {
        /// Also probe physical phones and tablets, which are otherwise only listed. A device another live session holds is still left alone unless `--device` names it.
        #[arg(long)]
        all_devices: bool,
        /// Download Google's Android Platform-Tools (adb) when no adb is installed. Running it accepts Google's Android SDK License Agreement for the person, so an agent asks them first.
        #[arg(long)]
        install_adb: bool,
    },
    /// Reach a phone without its cable: `wifi pair` and `wifi untether` for an Android phone, `wifi on` and `wifi off`
    /// for an iPhone or iPad.
    Wifi {
        #[command(subcommand)]
        command: WifiCommand,
    },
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
    /// Prepare a physical iOS device: `setup` checks the signing team, pairing, Developer Mode and the developer disk image; `register` adds a new device to the team. `phonedriver wifi on` drops the cable.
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
    /// user ids a VPN carries, DNS, and always-on VPN state (Android). `sensor network offline`, `2g`, `3g` or `lte` puts
    /// an Android emulator on that network until `sensor network clear`; `lossy` is refused (the emulator cannot lose
    /// packets). The iOS Simulator and a phone are refused: they use the computer's or their own network.
    Network {
        /// `offline`, `2g`, `3g`, `lte` or `lossy` to put an Android emulator on that network, `clear` to put it back.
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
    /// name that size with `--sizes`.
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
        /// Where the pictures and the manifest go.
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// A value for `{{name}}` in the file's text.
        #[arg(long = "var", value_name = "NAME=VALUE", value_parser = parse_var)]
        vars: Vec<(String, String)>,
    },
}

fn at_least_one(s: &str) -> Result<usize, String> {
    match s.parse::<usize>() {
        Ok(0) => Err("0 is not in 1..".to_string()),
        Ok(n) => Ok(n),
        Err(e) => Err(e.to_string()),
    }
}
