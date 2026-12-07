use super::*;
use clap::Args;

// Each verb's fields are their own struct, so clap derives one small function per verb (D1114).

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct BootVerb {
    /// The model (`"iPhone 17"`, `Pixel_9`; any case; the newest system when several have the name) or the id.
    pub(crate) name: Option<String>,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct ForkVerb {
    /// The model or id of the device to copy (omit it when one device is on), or `list`, or `rm` and the ids.
    pub(crate) args: Vec<String>,
    /// How many copies to make, 1 to 16.
    #[arg(short = 'n', long, default_value_t = 1)]
    pub(crate) n: usize,
    /// Shut the source down for the copy and start it again.
    #[arg(long)]
    pub(crate) stop: bool,
    /// With `rm`: every fork.
    #[arg(long)]
    pub(crate) all: bool,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct CheckpointVerb {
    /// A name for the checkpoint (letters, digits, `-`, `_`, `.`), or `save`, `rewind` or `rm` and a name, or
    /// `list`.
    pub(crate) args: Vec<String>,
    /// The app whose data is saved: its name or id.
    #[arg(long)]
    pub(crate) app: Option<String>,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct SnapshotVerb {
    /// Print only what changed since the last observation.
    #[arg(long)]
    pub(crate) diff: bool,
    /// Print only the elements that can be tapped, typed into or scrolled.
    #[arg(long)]
    pub(crate) interactive: bool,
    /// Print only this element's subtree, its own text uncut: `@ref`.
    #[arg(long, alias = "in")]
    pub(crate) within: Option<String>,
    /// Cut the output to this many lines.
    #[arg(long)]
    pub(crate) max_lines: Option<usize>,
    /// Read the screen's pixels with OCR and add the text the tree lacks. Done automatically when the tree is empty or a web view has no children.
    #[arg(long)]
    pub(crate) pixels: bool,
    /// Add the screen's accessibility problems: controls with no name a screen reader can say, and tap targets
    /// under 44x44pt on iOS or 48x48 on Android. With `--source`, a finding on an Android layout view gets the
    /// attribute change that ends it.
    #[arg(long)]
    pub(crate) audit: bool,
    /// Add what is drawn wrong: texts and controls that cover each other, text cut short or off the screen's side,
    /// text under WCAG AA's contrast (4.5:1, or 3:1 for large text), and a screen that did not redraw since this
    /// session's last `--layout`.
    #[arg(long)]
    pub(crate) layout: bool,
    /// With `--layout`: list the contrast findings on stock iOS buttons and bars, which are otherwise counted in
    /// one line.
    #[arg(long, requires = "layout")]
    pub(crate) all: bool,
    /// After each element, the file and line of the app's code that made it: a Flutter or React Native debug build, or an Android app's layout views. A Jetpack Compose app gets only its layout views that have an id: Compose lines are not in this release.
    #[arg(long)]
    pub(crate) source: bool,
    /// Save the device's own tree and a screenshot as a test fixture.
    #[arg(long, hide = true)]
    pub(crate) save_fixture: Option<String>,
    /// Where `--save-fixture` writes; the default is the core crate's fixture directory.
    #[arg(long, hide = true)]
    pub(crate) fixture_dir: Option<PathBuf>,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct ScreenshotVerb {
    /// Write the PNG to this file, as `-o` does.
    #[arg(conflicts_with = "output")]
    pub(crate) file: Option<PathBuf>,
    /// Write the PNG here, on this machine, instead of printing the path on the daemon's machine.
    #[arg(short, long)]
    pub(crate) output: Option<PathBuf>,
    /// Draw a box and the `@eN` ref on every element that can be tapped or typed into.
    #[arg(long)]
    pub(crate) marks: bool,
    /// Only this element (`@ref` or its text) with 8 points around it. The output says the screen point of the
    /// picture's top left: add it to a pixel of the picture to get the point to tap. With `--unlabeled`, only
    /// the unlabeled controls inside it.
    #[arg(long, value_name = "TARGET")]
    pub(crate) within: Option<String>,
    /// One small picture of just the controls the snapshot shows with no text, side by side, each with its ref
    /// beside it. With none on screen, no picture is taken.
    #[arg(long, conflicts_with = "marks")]
    pub(crate) unlabeled: bool,
    /// Only the parts of the screen with detail the snapshot has no text for (a map, a canvas, a chart), each
    /// cut out with the screen point of its top left. With none, no picture is taken.
    #[arg(long, conflicts_with_all = ["marks", "unlabeled", "within", "output", "file"])]
    pub(crate) unexplained: bool,
    /// Say what changed since this earlier screenshot (PNG), as text, instead of taking a picture: `same`, or the
    /// regions whose pixels differ and the text that differs in them (`~ "Save" → "Saved" at 130,208`), with the
    /// point to tap. With a second file, that file is compared instead of the screen now. Text is read from the
    /// pictures, so it works for any app.
    #[arg(long, num_args = 1..=2, value_names = ["BEFORE", "AFTER"], conflicts_with_all = ["marks", "unlabeled", "unexplained", "within", "output", "file"])]
    pub(crate) compare: Vec<PathBuf>,
    /// With `--compare`: also write the later picture with the changed regions boxed.
    #[arg(long, value_name = "FILE", requires = "compare")]
    pub(crate) diff_image: Option<PathBuf>,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct TapVerb {
    /// `@ref` from a snapshot, `#id` (quoted in a shell: `'#share'`), `x,y` in points, or the text of the element.
    pub(crate) target: String,
    /// With a text target, only an element with this role (`button`, `cell`, `textbox`, ...).
    #[arg(long)]
    pub(crate) role: Option<String>,
    /// Tap this many times, 80 ms apart.
    #[arg(long)]
    pub(crate) count: Option<u32>,
    /// Hold the press for this many milliseconds.
    #[arg(long)]
    pub(crate) long: Option<u32>,
    /// The tap opens a date or time picker: set it to this date (`2026-12-18`) or time (`19:45`, 24-hour), read it back and confirm.
    #[arg(long)]
    pub(crate) select: Option<String>,
    /// Tap a button that spends money or cannot be undone without asking the human. Only when the user has granted full autonomy.
    #[arg(long)]
    pub(crate) autonomous: bool,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct DragVerb {
    /// Where the finger goes down.
    pub(crate) from: String,
    /// Where it lifts.
    pub(crate) to: String,
    /// Run it even when it commits a payment or another held action, without asking the human. Only when the user has granted full autonomy.
    #[arg(long)]
    pub(crate) autonomous: bool,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct PinchVerb {
    /// `out` zooms in, `in` zooms out.
    #[arg(value_parser = ["in", "out"])]
    pub(crate) direction: String,
    /// The center of the pinch: `@ref`, `x,y` or text. Default is the middle of the screen.
    #[arg(long)]
    pub(crate) at: Option<String>,
    /// How far apart the fingers end (out) or start (in), as a share of the screen's shorter side; default 0.5.
    #[arg(long)]
    pub(crate) distance: Option<f32>,
    /// Run it even when it commits a payment or another held action, without asking the human. Only when the user has granted full autonomy.
    #[arg(long)]
    pub(crate) autonomous: bool,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct LaunchVerb {
    /// The app's name, package or bundle id; `phonedriver apps` lists them.
    pub(crate) app: String,
    /// Grant these runtime permissions first, so their dialog never appears: `notifications`, `camera`,
    /// `location`, or a full name such as `android.permission.CAMERA` (Android); `photos`, `location` and the other
    /// `simctl privacy` services (Simulator). A physical device only takes this for apps phonedriver installed or listed in `PHONEDRIVER_APPS_UNDER_TEST`.
    #[arg(long, value_delimiter = ',')]
    pub(crate) grant: Vec<String>,
    /// Stop the app first, so it opens on its first screen instead of where it was left.
    #[arg(long)]
    pub(crate) restart: bool,
    /// Start the app's launcher shortcut of this name instead, as `launch` lists them under `jumps` (Android).
    #[arg(long, value_name = "NAME", conflicts_with = "path")]
    pub(crate) jump: Option<String>,
    /// Go down this saved path of the app (`paths/<app id>/<NAME>.steps`, which `launch` lists) and answer with
    /// the screen it arrives on.
    #[arg(long, value_name = "NAME")]
    pub(crate) path: Option<String>,
    /// A value for a blank of the path, as `replay --var`.
    #[arg(long = "var", value_name = "NAME=VALUE", value_parser = parse_var, requires = "path")]
    pub(crate) vars: Vec<(String, String)>,
    /// Start a debuggable Jetpack Compose app again with phonedriver's reader in it, so `snapshot --source` and
    /// `where` name each Compose element's file and line (Android 10 or later). Refused in 0.2.0: Compose source
    /// lines are not in this release.
    #[arg(long, conflicts_with_all = ["jump", "path"])]
    pub(crate) source: bool,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct OpenVerb {
    /// The link, such as `https://example.com` or `myapp://item/3`.
    pub(crate) url: String,
    /// Open it in this app (name or id) instead of the default handler.
    #[arg(long)]
    pub(crate) app: Option<String>,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct AppsVerb {
    /// What to do to an app. Omit it to list apps.
    #[arg(value_parser = ["install", "stop", "clear", "uninstall", "grant", "revoke", "notify"])]
    pub(crate) action: Option<String>,
    /// The app file to install (on the daemon's machine), or the app to act on.
    pub(crate) target: Option<String>,
    /// For `grant` and `revoke`: `notifications`, `camera`, `location`, or a full name such as
    /// `android.permission.CAMERA` (Android); `photos`, `location` and the other `simctl privacy` services
    /// (Simulator). For `notify`: the push notification as one JSON argument, such as
    /// `'{"aps":{"alert":"Hi"}}'`.
    pub(crate) permissions: Vec<String>,
    /// For `notify`: read the push notification's JSON from this file instead.
    #[arg(long, value_name = "PATH")]
    pub(crate) file: Option<std::path::PathBuf>,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct SwipeVerb {
    /// Where the finger moves.
    #[arg(value_parser = DIRECTIONS)]
    pub(crate) direction: String,
    /// Start the drag at this element or point: `@ref`, `x,y` or text.
    #[arg(long)]
    pub(crate) from: Option<String>,
    /// Share of the screen to cross, 0 to 1; the default is 0.5.
    #[arg(long)]
    pub(crate) distance: Option<f32>,
    /// Drag quickly, which lets a list fling.
    #[arg(long)]
    pub(crate) fast: bool,
    /// Run it even when it commits a payment or another held action, without asking the human. Only when the user has granted full autonomy.
    #[arg(long)]
    pub(crate) autonomous: bool,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct ScrollVerb {
    /// Which way more content should show.
    #[arg(value_parser = DIRECTIONS)]
    pub(crate) direction: String,
    /// The element to scroll: `@ref` or text. The default is the largest scrollable one.
    #[arg(long, alias = "in")]
    pub(crate) within: Option<String>,
    /// Keep scrolling until this text (`A|B` for either) or `@ref` is on screen.
    #[arg(long)]
    pub(crate) until: Option<String>,
    /// Give up after this many scrolls (the default is 30).
    #[arg(long)]
    pub(crate) max: Option<u32>,
    /// Keep scrolling and print every row of the list, up to this many (100 when no number is given).
    #[arg(long, num_args = 0..=1, default_missing_value = "100", conflicts_with = "until")]
    pub(crate) collect: Option<u32>,
    /// Run it even when it commits a payment or another held action, without asking the human. Only when the user has granted full autonomy.
    #[arg(long)]
    pub(crate) autonomous: bool,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct WhereVerb {
    /// The element: `@ref`, `#id` or its text.
    pub(crate) target: String,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct FindVerb {
    /// The text to look for; `A|B` finds either.
    pub(crate) text: String,
    /// Only elements with this role, such as `button` or `cell`.
    #[arg(long)]
    pub(crate) role: Option<String>,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct TypeVerb {
    /// The text. Leave it out with `--secret`.
    pub(crate) text: Option<String>,
    /// Tap this field first: `@ref`, `x,y` or the field's text.
    #[arg(long)]
    pub(crate) into: Option<String>,
    /// How to enter it: `paste` (fast), `set` (replace the field's value) or `keys` (one key at a time).
    #[arg(long, value_parser = ["paste", "set", "keys"])]
    pub(crate) mode: Option<String>,
    /// Press enter after the text.
    #[arg(long)]
    pub(crate) submit: bool,
    /// With `--into`, add to the field's text instead of replacing it.
    #[arg(long)]
    pub(crate) append: bool,
    /// Read the text from stdin or PHONEDRIVER_SECRET and keep it out of logs and traces.
    #[arg(long)]
    pub(crate) secret: bool,
    /// With `--submit`, send a form that spends money or cannot be undone without asking the human. Only when the user has granted full autonomy.
    #[arg(long)]
    pub(crate) autonomous: bool,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct SetVerb {
    /// One `field=value` each: the field is the text beside it or an `@ref`, and the first `=` splits.
    #[arg(required_unless_present_any = ["secret", "persona"])]
    pub(crate) fields: Vec<String>,
    /// Fill every text field on the screen that asks for a value of this test persona (name, email, phone,
    /// password, address, city, zip and the others) in one call: edge-unicode, rtl-arabic, long-names, leap-day
    /// or invalid-email. A `field=value` given too beats the persona's value, and one it has nothing for is added.
    /// The persona's password is typed as a secret.
    #[arg(long, value_name = "NAME")]
    pub(crate) persona: Option<String>,
    /// A field whose value is read from stdin or PHONEDRIVER_SECRET, never from arguments; set last.
    #[arg(long, value_name = "FIELD")]
    pub(crate) secret: Option<String>,
    /// Run it even when it taps a payment or another held action, without asking the human. Only when the user has granted full autonomy.
    #[arg(long)]
    pub(crate) autonomous: bool,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct ClearVerb {
    /// `@ref`, `x,y` or the field's text.
    pub(crate) target: String,
    /// Run it even when it commits a payment or another held action, without asking the human. Only when the user has granted full autonomy.
    #[arg(long)]
    pub(crate) autonomous: bool,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct ShellVerb {
    /// The command, such as `cmd uimode night yes`. Leave it out with `--secret`.
    pub(crate) command: Option<String>,
    /// Keep only output lines containing one of these words, separated by `|`, ignoring case.
    #[arg(long)]
    pub(crate) grep: Option<String>,
    /// Keep this many lines of output (default 40, 0 keeps all).
    #[arg(long)]
    pub(crate) head: Option<usize>,
    /// Run a command that is refused on a physical device (wipes, `rm -r` of storage, removing apps phonedriver did not install).
    #[arg(long)]
    pub(crate) force: bool,
    /// Kill the command after this many seconds (default 30, at most 600).
    #[arg(long)]
    pub(crate) time_limit: Option<u64>,
    /// Read the command from stdin or PHONEDRIVER_SECRET and keep it out of logs and traces.
    #[arg(long)]
    pub(crate) secret: bool,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct SaveVerb {
    /// Where to write the steps, one JSON object a line.
    pub(crate) file: PathBuf,
    /// Save the steps of two or more devices as one scene, in the order they were done, each step naming who
    /// did it: `--as alice=emulator-5554 --as bob=emulator-5558`. Experimental.
    #[arg(long = "as", value_name = "NAME=DEVICE", value_parser = crate::scene::parse_person)]
    pub(crate) people: Vec<(String, String)>,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct ReplayVerb {
    /// The steps file.
    pub(crate) file: PathBuf,
    /// Start at this step (1 is the first), after doing the one before it yourself.
    #[arg(long, default_value_t = 1)]
    pub(crate) from: usize,
    /// Compare the screen after each step with the screenshot this folder keeps for it, and stop at the first
    /// whose text changed. A step with no screenshot there keeps its own. The status bar and a Simulator's home indicator are left out.
    #[arg(long, value_name = "DIR")]
    pub(crate) screens: Option<PathBuf>,
    /// A value for `{{name}}` in the file's text, such as `--var user=ada`; repeat it for more. `{{run}}` is a
    /// short id new in every replay. A variable is not a secret: a secret is read from the environment variable
    /// the file names (`PHONEDRIVER_SECRET_1`, ...).
    #[arg(long = "var", value_name = "NAME=VALUE", value_parser = parse_var)]
    pub(crate) vars: Vec<(String, String)>,
    /// Run on another build of an app than the one the file was saved on, which it otherwise refuses.
    #[arg(long)]
    pub(crate) any_build: bool,
    /// Stop after this step: an approval given for one step covers that step alone.
    #[arg(skip)]
    pub(crate) until: Option<usize>,
    /// Go on after a failed assertion and report every one that failed (the exit code is 6), where it stops at
    /// the first.
    #[arg(long)]
    pub(crate) keep_going: bool,
    /// When the control a step names is gone, find it by where it sat between its neighbours and say what was
    /// found; it refuses a control of another kind, one that spends or deletes, and a choice between two.
    #[arg(long)]
    pub(crate) heal: bool,
    /// With `--heal`: write the healed steps back to the file, once every step of the run has passed.
    #[arg(long, requires = "heal")]
    pub(crate) write: bool,
    /// The device of each person a scene's steps name, such as `--as alice=emulator-5554`; repeat it for each.
    /// Experimental.
    #[arg(long = "as", value_name = "NAME=DEVICE", value_parser = crate::scene::parse_person)]
    pub(crate) people: Vec<(String, String)>,
    /// Give a person of the scene an Android user of their own for this run, with these apps, on the lane `--as`
    /// gives them, such as `--profile bob=com.example.chat`. It is removed when the run ends. Experimental.
    #[arg(long = "profile", value_name = "NAME=PACKAGE[,PACKAGE]", value_parser = crate::profile::parse)]
    pub(crate) profiles: Vec<(String, Vec<String>)>,
    /// Pin the environment this file holds for the run (`phonedriver env`) instead of the `.env` file beside the
    /// steps, and put it back afterwards.
    #[arg(long, value_name = "FILE")]
    pub(crate) env: Option<PathBuf>,
    /// Leave the `.env` file beside the steps alone: run on the device as it is.
    #[arg(long)]
    pub(crate) no_env: bool,
    /// Shake the run on an Android emulator or an iOS Simulator: between steps, a rotation, the app sent to the
    /// background and back, its process killed in the background and the app brought back, a low-memory signal,
    /// a notification, or three seconds without network, chosen by this seed (`--chaos 7`, or `--chaos 7:50`
    /// for an interruption in half of the gaps; 30 percent otherwise). A Simulator has no low-memory signal and
    /// no network of its own, so those two are skipped there and the reply says so. The same seed shakes the
    /// same places. The reply names the interruptions and the step that broke. A step that spends money or
    /// deletes is never interrupted before it.
    #[arg(long, value_name = "SEED[:PERCENT]")]
    pub(crate) chaos: Option<String>,
    /// Run once for each test persona and say how each went (`edge-unicode,rtl-arabic`): a persona is a fixed
    /// set of values that fill the file's `{{name}}`, `{{first}}`, `{{last}}`, `{{email}}`, `{{phone}}`,
    /// `{{username}}`, `{{birthday}}`, `{{address}}`, `{{city}}`, `{{zip}}`, `{{company}}` and `{{bio}}`. The
    /// personas are edge-unicode, rtl-arabic, long-names, leap-day and invalid-email. A `--var` beats a persona's
    /// value.
    #[arg(long, value_name = "PERSONA", value_delimiter = ',')]
    pub(crate) persona: Vec<String>,
    /// A condition held after every step, such as `--invariant no-text:Error`; repeat it for more. It is
    /// `text:TEXT`, `no-text:TEXT`, `screen:TEXT`, `audit`, `net-clean`, `perf:LIMIT[,LIMIT]` (as `assert perf`,
    /// each step's frames counted from before it) or `storage:CHECK[,CHECK]` (as `assert storage`, against the
    /// session's baseline, else one taken before the first step). The first that does not hold stops the replay
    /// and names the step.
    #[arg(long = "invariant", value_name = "SPEC", value_parser = crate::assertion::invariant)]
    pub(crate) invariants: Vec<crate::assertion::Invariant>,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct DevVerb {
    /// The built app: an `.apk`, or an iOS Simulator `.app` folder.
    pub(crate) artifact: PathBuf,
    /// The saved path to the screen being worked on; `<app id>/<name>` when two apps have a path of that name.
    #[arg(long, value_name = "NAME")]
    pub(crate) path: String,
    /// Install, go down the path and print the difference once, then exit: 0 when the path arrived, 1 when not.
    #[arg(long)]
    pub(crate) once: bool,
    /// A value for a blank of the path, as `replay --var`.
    #[arg(long = "var", value_name = "NAME=VALUE", value_parser = parse_var)]
    pub(crate) vars: Vec<(String, String)>,
    /// The build command, after `--`: `dev app-debug.apk --path checkout -- ./gradlew assembleDebug`. With it,
    /// `dev` watches the files git lists in this folder and runs the command on each change; a build that
    /// fails prints its last lines and installs nothing.
    #[arg(last = true, value_name = "BUILD")]
    pub(crate) build: Vec<String>,
    /// Reload a Flutter or React Native app in place after a change to its Dart or JavaScript instead of building
    /// and installing; a change to native code, build files or dependencies is built (with a build command) or waits
    /// for your build. `auto` reloads Flutter when `--vm-service` is given and React Native when this folder is a
    /// React Native project. With `--once`, only `flutter` or `rn` reload.
    #[arg(long, value_name = "WHICH", value_enum, num_args = 0..=1, default_value_t, default_missing_value = "auto")]
    pub(crate) hot_reload: crate::dev::HotReload,
    /// Flutter: the VM service of a running `flutter run`, as the `http://127.0.0.1:…` address it prints, or the
    /// file it writes with `--vmservice-out-file`.
    #[arg(long, value_name = "ADDRESS|FILE")]
    pub(crate) vm_service: Option<String>,
    /// React Native: the port Metro listens on, on this machine.
    #[arg(long, value_name = "PORT", default_value_t = 8081)]
    pub(crate) metro_port: u16,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct TeachVerb {
    /// The steps file: `internet` saves `internet.steps`; `paths/<app id>/<name>.steps` saves a path of that app.
    #[arg(required_unless_present = "stop")]
    pub(crate) file: Option<PathBuf>,
    /// Open this app on its first screen before watching, so the flow starts there and replays from anywhere.
    #[arg(long)]
    pub(crate) app: Option<String>,
    /// End the teaching on the device; the shell that began it saves the steps.
    #[arg(long, conflicts_with_all = ["file", "app"])]
    pub(crate) stop: bool,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct RecordVerb {
    /// What to do: `start` or `stop`.
    #[arg(value_parser = ["start", "stop"])]
    pub(crate) action: String,
    /// With `start`: write the video to this path on the daemon's machine instead of under its `tmp` folder.
    #[arg(short, long)]
    pub(crate) output: Option<PathBuf>,
    /// With `start`: hand the video back at this constant frame rate, 1 to 60. Above 30 an Android device's stream
    /// is asked for that many too.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=60))]
    pub(crate) fps: Option<u32>,
    /// With `start`: draw a ripple where each tap went, in a 60 fps copy unless `--fps` says otherwise.
    #[arg(long)]
    pub(crate) ripples: bool,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct DemoVerb {
    /// `on` or `off`; without it, say whether the status bar is dressed.
    #[arg(value_parser = ["on", "off"])]
    pub(crate) action: Option<String>,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct EnvVerb {
    /// `set` or `restore`; without one, say what is pinned.
    #[arg(value_parser = ["set", "restore"])]
    pub(crate) action: Option<String>,
    /// With `set`: `key=value` pairs. The keys are locale, tz, clock, font, theme, animations, time, battery, wifi and demo. `clock` is `12` or `24`, the hour format: it does not set or freeze the time. `time` pins the time the status bar shows (`9:41` or `2026-12-01T09:41:00Z`); `battery` is `15`, `15:unplugged`, `100:charging` or `100:charged`; `wifi` is `on` or `off`. On the Simulator `time`, `battery` and `wifi` change only the status bar.
    pub(crate) pairs: Vec<String>,
    /// With `set`: read the pairs from this file (pairs on the command line win).
    #[arg(long, value_name = "FILE")]
    pub(crate) from: Option<PathBuf>,
    /// With `set`: write the pairs to this file, for `replay` to pin beside the steps.
    #[arg(long, value_name = "FILE")]
    pub(crate) save: Option<PathBuf>,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct MatrixVerb {
    /// The steps file.
    pub(crate) file: PathBuf,
    /// Locales, such as `en-US,de-DE,ja-JP`.
    #[arg(long, alias = "locales", value_delimiter = ',')]
    pub(crate) locale: Vec<String>,
    /// `light`, `dark` or both.
    #[arg(long, value_delimiter = ',')]
    pub(crate) theme: Vec<String>,
    /// Font scales, such as `1,1.3,2`.
    #[arg(long, value_delimiter = ',')]
    pub(crate) font: Vec<String>,
    /// Screen sizes as pixels and density, such as `default,720x1280@320`, on an Android emulator. `default` is
    /// the device's own size, which Android does not pin.
    #[arg(long, value_delimiter = ',')]
    pub(crate) size: Vec<String>,
    /// Time zones, such as `Europe/Berlin,Asia/Tokyo`.
    #[arg(long, value_delimiter = ',')]
    pub(crate) tz: Vec<String>,
    /// `12` and `24`.
    #[arg(long, value_delimiter = ',')]
    pub(crate) clock: Vec<String>,
    /// Networks of an Android emulator, as `sensor network` takes them: `full,3g,edge,lossy,offline`. Each run puts
    /// the network back after it, also when it fails.
    #[arg(long, value_delimiter = ',')]
    pub(crate) network: Vec<String>,
    /// Batteries, as `env set battery=` takes them: `100:charged,15:unplugged`.
    #[arg(long, value_delimiter = ',')]
    pub(crate) battery: Vec<String>,
    /// `on`, `off` or both: the Wi-Fi, as `env set wifi=` takes it.
    #[arg(long, value_delimiter = ',')]
    pub(crate) wifi: Vec<String>,
    /// Times the status bar shows, as `env set time=` takes them: `09:41,23:15`.
    #[arg(long, value_delimiter = ',')]
    pub(crate) time: Vec<String>,
    /// Devices to spread the runs over, at once; each device runs its share one after another.
    #[arg(long, value_delimiter = ',')]
    pub(crate) on: Vec<String>,
    /// Check each screen for cut text, and for text that stays the same across locales.
    #[arg(long)]
    pub(crate) text: bool,
    /// With `--text`: strings that are the same in every language on purpose.
    #[arg(long, value_delimiter = ',')]
    pub(crate) keep: Vec<String>,
    /// Check each screen for what is drawn wrong, as `snapshot --layout` does.
    #[arg(long)]
    pub(crate) layout: bool,
    /// With `--layout`: list the contrast findings on stock iOS buttons and bars too.
    #[arg(long, requires = "layout")]
    pub(crate) all: bool,
    /// Where failure screenshots go.
    #[arg(long, value_name = "DIR")]
    pub(crate) out: Option<PathBuf>,
    /// A value for `{{name}}` in the file's text, as in `replay`.
    #[arg(long = "var", value_name = "NAME=VALUE", value_parser = parse_var)]
    pub(crate) vars: Vec<(String, String)>,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct DiffBuildsVerb {
    /// The steps file.
    pub(crate) file: PathBuf,
    /// The old build: an `.apk`, or a Simulator's `.app`.
    #[arg(long, value_name = "FILE")]
    pub(crate) old: PathBuf,
    /// The new build of the same app.
    #[arg(long, value_name = "FILE")]
    pub(crate) new: PathBuf,
    /// Runs of each build, in turns. What differs counts when it differs in every pair; times need 2.
    #[arg(long, default_value_t = 3, value_parser = clap::value_parser!(u32).range(1..=20))]
    pub(crate) runs: u32,
    /// Devices to spread the pairs of runs over, at once: pair 1 runs whole on the first, pair 2 on the second, and so
    /// on round. They have to be alike: one system version and one screen size.
    #[arg(long, value_delimiter = ',')]
    pub(crate) on: Vec<String>,
    /// Where the report goes (`diff-builds-<date>-<time>`).
    #[arg(short, long, value_name = "DIR")]
    pub(crate) out: Option<PathBuf>,
    /// A value for `{{name}}` in the file's text, as in `replay`.
    #[arg(long = "var", value_name = "NAME=VALUE", value_parser = parse_var)]
    pub(crate) vars: Vec<(String, String)>,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct StoreShotsVerb {
    #[command(subcommand)]
    pub(crate) command: StoreShotsCommand,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct LogsVerb {
    /// The app's name or id; the default is the app in front.
    pub(crate) app: Option<String>,
    /// Keep only lines containing one of these words, separated by `|`, ignoring case.
    #[arg(long)]
    pub(crate) grep: Option<String>,
    /// Keep this many of the last lines (default 20, 40 requests with `--net`; 0 keeps all).
    #[arg(long)]
    pub(crate) head: Option<usize>,
    /// Read this many seconds back (default 60).
    #[arg(long)]
    pub(crate) since: Option<u64>,
    /// List the web page's requests seen in this session, newest last, instead of log lines.
    #[arg(long)]
    pub(crate) net: bool,
    /// With `--net`, only the requests that failed.
    #[arg(long, requires = "net")]
    pub(crate) failed: bool,
    /// With `--net`, show paths even after a password or code field was on screen: what a person typed there may be
    /// in them, and it cannot be masked.
    #[arg(long, requires = "net")]
    pub(crate) paths: bool,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct SensorVerb {
    #[command(subcommand)]
    pub(crate) command: SensorCommand,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct NotificationsVerb {
    /// Only this app's: a name or an id.
    #[arg(long)]
    pub(crate) app: Option<String>,
    /// How many to list (the default is 20).
    #[arg(long)]
    pub(crate) limit: Option<u32>,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct PageVerb {
    /// Keep only lines containing one of these words, separated by `|`, ignoring case.
    #[arg(long)]
    pub(crate) grep: Option<String>,
    /// Print the whole page, however long.
    #[arg(long)]
    pub(crate) all: bool,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct SettingVerb {
    /// What to do: `find`, `get`, `set`, `open` or `restore`.
    #[arg(value_parser = ["find", "get", "set", "open", "restore"])]
    pub(crate) action: String,
    /// Words to look for, the key, keys each followed by its new value, the screen's key, or the keys to restore.
    #[arg(required_if_eq_any = [("action", "find"), ("action", "get"), ("action", "set"), ("action", "open")])]
    pub(crate) args: Vec<String>,
    /// Write a setting the device marks as one its user must confirm, on a physical device.
    #[arg(long)]
    pub(crate) force: bool,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct FilesVerb {
    /// `push` (to the device), `pull` (from it) or `list`.
    #[arg(value_parser = ["push", "pull", "list"])]
    pub(crate) action: String,
    /// For `push`, a file in the allowed folder; for `pull`, a path on the device such as `Download/a.pdf`;
    /// for `list`, one folder to see more of.
    pub(crate) name: Option<String>,
    /// Where a push goes instead of the folder its type picks: `photos` or `downloads`.
    #[arg(long, value_parser = ["photos", "downloads"])]
    pub(crate) to: Option<String>,
    /// The human approved this transfer on their own phone.
    #[arg(long)]
    pub(crate) autonomous: bool,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct ClipboardVerb {
    /// `get` (the default) or `set`.
    #[arg(value_parser = ["get", "set"])]
    pub(crate) action: Option<String>,
    /// The text for `set`.
    pub(crate) text: Option<String>,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct PressVerb {
    /// The key or button.
    pub(crate) key: String,
    /// Run it even when it commits a payment or another held action, without asking the human. Only when the user has granted full autonomy.
    #[arg(long)]
    pub(crate) autonomous: bool,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct WaitVerb {
    /// `settled`, a text or `@ref` to appear, `gone:<text>` (or `gone:@ref`) to leave, `vpn:up`, `vpn:down`,
    /// `log:<text>`, `notification:<text>`, `request:<text>` or `human:<what the person is to do>`.
    pub(crate) condition: String,
    /// With `log:` or `notification:`, only this app's: its name or id.
    #[arg(long)]
    pub(crate) app: Option<String>,
    /// With `human:`, what ends the wait: a text or `@ref` to appear, or `gone:<text>`. Without it the wait
    /// ends when the screen is another one and has been still for 3 s.
    #[arg(long)]
    pub(crate) until: Option<String>,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct CheckVerb {
    /// The text beside the value, or an `@ref`.
    pub(crate) target: String,
    /// Fail unless the value is this (case, width and runs of spaces aside).
    #[arg(long)]
    pub(crate) equals: Option<String>,
    /// A name for the value in the reply.
    #[arg(long = "as", value_name = "NAME")]
    pub(crate) name: Option<String>,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct BatchVerb {
    /// One command line per step, in quotes.
    pub(crate) steps: Vec<String>,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct ExpectVerb {
    /// `dismiss:"<label>"` or `alerts:allow|deny|stop`. Setting replaces the orders in force.
    pub(crate) orders: Vec<String>,
    /// Remove the session's orders.
    #[arg(long)]
    pub(crate) clear: bool,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct ProfileVerb {
    #[command(subcommand)]
    pub(crate) command: crate::profile::ProfileCommand,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct BugVerb {
    /// The page to write, or a folder to write it in; `bug-<date>-<time>.html` (UTC) in the current folder by default.
    /// The steps file goes beside it.
    #[arg(short, long)]
    pub(crate) output: Option<PathBuf>,
    /// Print the report as Markdown with the steps in it, and write nothing.
    #[arg(long, conflicts_with_all = ["html", "text"])]
    pub(crate) md: bool,
    /// Write the page, which `bug` does without this too.
    #[arg(long, conflicts_with = "text")]
    pub(crate) html: bool,
    /// Print only the text to paste into an issue and write no page; the steps file it names is written, and
    /// where is said on stderr.
    #[arg(long)]
    pub(crate) text: bool,
    /// Keep only the last N steps in the steps file.
    #[arg(long, value_name = "N", value_parser = at_least_one)]
    pub(crate) last: Option<usize>,
    /// Also write the kept video, about the last 30 s of the screen, to PATH: `.mp4`, or `.h264` for the raw stream.
    #[arg(long, value_name = "PATH", conflicts_with = "md")]
    pub(crate) video: Option<PathBuf>,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct DaemonVerb {
    #[command(subcommand)]
    pub(crate) command: Option<DaemonCommand>,
    /// Run detached from the terminal; the CLI starts the daemon this way when none is running.
    #[arg(long)]
    pub(crate) detach: bool,
    /// Keep observation text and text targets in the trace files.
    #[arg(long, env = "PHONEDRIVER_TRACE_FULL", value_parser = BoolishValueParser::new())]
    pub(crate) trace_full: bool,
    /// Keep a copy of every screenshot next to the trace file.
    #[arg(long, env = "PHONEDRIVER_TRACE_SCREENS", value_parser = BoolishValueParser::new())]
    pub(crate) trace_screens: bool,
    /// The host's side of the farm: speak the daemon's protocol on stdin and stdout, for `ssh host phonedriver daemon --stdio`.
    #[arg(long, conflicts_with = "detach")]
    pub(crate) stdio: bool,
    /// With `--stdio`: set NAME=VALUE for the daemon it starts (`phonedriver.toml` names them).
    #[arg(long, requires = "stdio", value_name = "NAME=VALUE")]
    pub(crate) env: Vec<String>,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct FarmVerb {
    #[command(subcommand)]
    pub(crate) command: FarmCommand,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct DoctorVerb {
    /// Also probe physical phones and tablets, which are otherwise only listed. A device another live session holds is still left alone unless `--device` names it.
    #[arg(long)]
    pub(crate) all_devices: bool,
    /// Download Google's Android Platform-Tools (adb) when no adb is installed. Running it accepts Google's Android SDK License Agreement for the person, so an agent asks them first.
    #[arg(long)]
    pub(crate) install_adb: bool,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct WifiVerb {
    #[command(subcommand)]
    pub(crate) command: WifiCommand,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct InitVerb {
    /// Print what would be done and change nothing.
    #[arg(long)]
    pub(crate) dry_run: bool,
    /// Stop after the agents; do not run the doctor checks.
    #[arg(long)]
    pub(crate) register_only: bool,
    /// Also put the skill (what `phonedriver skill` prints) where each agent found reads a person's own skills.
    #[arg(long)]
    pub(crate) skill: bool,
    /// Take out what `init` and `start` put in each agent: the server entry, and the skill if its text is this version's. Anything else is left and named.
    #[arg(long, conflicts_with_all = ["skill", "register_only"])]
    pub(crate) remove: bool,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct StartVerb {
    /// Answer yes to the questions that are safe to answer for the person (see docs/reference.md); never to a download.
    #[arg(long)]
    pub(crate) yes: bool,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct LiveVerb {
    /// The port to listen on, on 127.0.0.1. By default one the system picks.
    #[arg(long, default_value_t = 0)]
    pub(crate) port: u16,
    /// Let a click on a desktop notification open this page: its address, key and all, is kept in an owner-only file
    /// under phonedriver's home while this runs.
    #[arg(long)]
    pub(crate) notify_link: bool,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct ExposeVerb {
    /// The app's id, as its folder under `paths/` is named.
    pub(crate) app: String,
    /// Print the tools, their arguments and the files they come from, and exit.
    #[arg(long)]
    pub(crate) list: bool,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct IosVerb {
    #[command(subcommand)]
    pub(crate) command: IosCommand,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct AssertVerb {
    /// What to hold the screen to, and the text, target or file it takes. `perf` takes limits on the app in front,
    /// all of which must hold: `jank<=P` (percent of the frames that were janky), `slow_ui<=P`, `worst_ms<=N`,
    /// `mem_mb<=N`, and on iOS `cpu<=P` (percent of one core) and `threads<=N`; `=` reads as `<=`. Frames are those drawn since the count was last started (`--expect perf`
    /// on the action before starts it); an emulator's frame times say little about a phone's. `storage` takes
    /// `clean`, `max-added=N` or `no-secrets`, against the session's `storage --begin`.
    pub(crate) args: Vec<String>,
    /// With `pixels`: only this part of the screen, `x,y,width,height` in points.
    #[arg(long)]
    pub(crate) region: Option<String>,
    /// With `pixels`: the share of the picture, in percent, that may differ (default 0).
    #[arg(long)]
    pub(crate) tolerance: Option<f32>,
    /// With `pixels`: keep the screen as it is now as the baseline file.
    #[arg(long)]
    pub(crate) update: bool,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct RoutesVerb {
    /// The app, by name or id; the one in front by default.
    pub(crate) app: Option<String>,
    /// Send each link the awkward inputs.
    #[arg(long)]
    pub(crate) fuzz: bool,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct DrainVerb {
    /// The app, by name or id; the one in front by default.
    pub(crate) app: Option<String>,
    /// Keep the counters now, to compare against.
    #[arg(long)]
    pub(crate) begin: bool,
    /// Send the app home for this many seconds and measure there, even when a baseline was kept.
    #[arg(long)]
    pub(crate) idle: Option<u64>,
}

#[derive(Args, Clone)]
#[group(skip)]
pub(crate) struct StorageVerb {
    /// The app, by name or id; the one in front by default.
    pub(crate) app: Option<String>,
    /// Keep the data as it is now, to compare against.
    #[arg(long)]
    pub(crate) begin: bool,
}

fn at_least_one(s: &str) -> Result<usize, String> {
    match s.parse::<usize>() {
        Ok(0) => Err("0 is not in 1..".to_string()),
        Ok(n) => Ok(n),
        Err(e) => Err(e.to_string()),
    }
}
