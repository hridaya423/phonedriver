//! Desktop notifications for the moments a phone needs a person (decision D164).
//!
//! The daemon calls `Notifier::raise` where a call ends in a state only a person can leave. It returns at once: the
//! system's own tool runs apart from the call, and a system with no tool gets nothing and fails nothing. A click
//! brings the device's window forward, or opens the live page, where the system's tools can do that (decision D1137).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

pub const TITLE: &str = "phonedriver needs you";

const BODY_CHARS: usize = 200;

/// What the person reads: the device and what is needed there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub body: String,
    /// The window on this computer that shows the device.
    pub window: Option<Window>,
    pub live: Option<LiveLink>,
}

/// A window on this computer that shows a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Window {
    Simulator,
    /// An Android emulator, by the console port its window's title ends in.
    Emulator(u16),
}

impl Window {
    /// The window a device id names; a phone has none here.
    pub fn of(id: &str) -> Option<Window> {
        let id = phonedriver_core::device::lane_of(id).0;
        if id.starts_with("sim:") {
            return Some(Window::Simulator);
        }
        id.strip_prefix("android:emulator-")?
            .parse()
            .ok()
            .map(Window::Emulator)
    }
}

/// The running live page, as `phonedriver live --notify-link` left it: its address, which holds the run's key, and
/// the owner-only page that goes there.
#[derive(Clone, PartialEq, Eq)]
pub struct LiveLink {
    pub url: String,
    pub page: PathBuf,
}

impl std::fmt::Debug for LiveLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveLink")
            .field("page", &self.page)
            .finish_non_exhaustive()
    }
}

const LINK_FILE: &str = "live-focus.html";
const LINK_PREFIX: &str = "live-focus-";
const LINK_SUFFIX: &str = ".html";
const LINK_START: &str = "content=\"0;url=";
const LINK_ANSWER_WAIT: Duration = Duration::from_millis(500);

impl LiveLink {
    /// Writes the page that goes to `url`, owner-only, under `home`, keyed by process id so concurrent `live` runs do
    /// not remove each other's file.
    pub fn write(home: &Path, url: &str) -> std::io::Result<LiveLink> {
        Self::write_named(
            home,
            &format!("{LINK_PREFIX}{}{LINK_SUFFIX}", std::process::id()),
            url,
        )
    }

    fn write_named(home: &Path, name: &str, url: &str) -> std::io::Result<LiveLink> {
        use std::io::Write;
        crate::private::dir(home)?;
        let page = home.join(name);
        match std::fs::remove_file(&page) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let html = format!(
            "<!doctype html>\n<meta charset=\"utf-8\">\n<meta http-equiv=\"refresh\" {LINK_START}{url}\">\n<title>phonedriver live</title>\n"
        );
        crate::private::options()
            .write(true)
            .create_new(true)
            .open(&page)?
            .write_all(html.as_bytes())?;
        Ok(LiveLink {
            url: url.to_string(),
            page,
        })
    }

    fn parse_file(page: PathBuf) -> Option<(LiveLink, u16)> {
        let page = std::path::absolute(page).ok()?;
        let html = std::fs::read_to_string(&page).ok()?;
        let url = html.split_once(LINK_START)?.1.split_once('"')?.0;
        let (port, key) = url.strip_prefix("http://127.0.0.1:")?.split_once("/#k=")?;
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let port = port.parse().ok()?;
        Some((
            LiveLink {
                url: url.to_string(),
                page,
            },
            port,
        ))
    }

    /// Valid link files under `home`, newest first.
    fn candidates(home: &Path) -> Vec<(LiveLink, u16)> {
        let Ok(entries) = std::fs::read_dir(home) else {
            return Vec::new();
        };
        let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name();
                let s = name.to_str()?;
                let matches =
                    s == LINK_FILE || (s.starts_with(LINK_PREFIX) && s.ends_with(LINK_SUFFIX));
                if !matches {
                    return None;
                }
                let modified = e
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::UNIX_EPOCH);
                Some((modified, e.path()))
            })
            .collect();
        files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        files
            .into_iter()
            .filter_map(|(_, path)| Self::parse_file(path))
            .collect()
    }

    /// The newest valid link left under `home`, with its port; `None` when there is none or none holds the live
    /// page's address.
    #[cfg(test)]
    fn read(home: &Path) -> Option<(LiveLink, u16)> {
        Self::candidates(home).into_iter().next()
    }

    /// The newest link under `home` whose live page still answers.
    async fn running(home: &Path) -> Option<LiveLink> {
        for (link, port) in Self::candidates(home) {
            let connect = tokio::net::TcpStream::connect(("127.0.0.1", port));
            if matches!(
                tokio::time::timeout(LINK_ANSWER_WAIT, connect).await,
                Ok(Ok(_))
            ) {
                return Some(link);
            }
        }
        None
    }
}

impl Notice {
    pub fn new(device: &str, what: &str) -> Notice {
        Notice {
            title: TITLE.into(),
            body: clean(&format!("{device}: {what}"), BODY_CHARS),
            window: None,
            live: None,
        }
    }
}

/// The first sentence of a hint, which says what to do; the rest names commands.
pub fn first_sentence(hint: &str) -> String {
    match hint.split_once(". ") {
        Some((first, _)) => format!("{first}."),
        None => hint.to_string(),
    }
}

/// What the person calls the device: its model, or its id when the source does not list it.
pub async fn device_name(source: &dyn super::DeviceSource, id: &str) -> String {
    let device = phonedriver_core::device::lane_of(id).0;
    let listed = source.list_for(Some(device)).await.unwrap_or_default();
    listed
        .into_iter()
        .find(|l| l.id == device && !l.model.trim().is_empty())
        .map_or_else(|| id.to_string(), |l| l.model)
}

/// Text from outside, a device's name or an app's, as one line the system tool shows whole: control characters
/// (a newline among them) become spaces, runs of spaces one, and a long text ends in `…`.
fn clean(text: &str, max: usize) -> String {
    let line = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if line.chars().count() <= max {
        return line;
    }
    let mut cut: String = line.chars().take(max - 1).collect();
    cut.push('…');
    cut
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Mac,
    Windows,
    Linux,
}

impl Os {
    pub fn here() -> Os {
        if cfg!(target_os = "macos") {
            Os::Mac
        } else if cfg!(windows) {
            Os::Windows
        } else {
            Os::Linux
        }
    }
}

/// The system tool's command line. The notice's text is only ever an argument or an environment variable of the
/// tool, never a part of code it runs, so a name holding quotes or a newline cannot run anything.
#[derive(Clone, PartialEq, Eq)]
pub struct Spec {
    pub program: &'static str,
    pub args: Vec<String>,
    pub env: Vec<(&'static str, String)>,
    /// What to do when the tool prints that the notification was clicked.
    pub on_focus: Option<Focus>,
    /// The plainer command to run when this one fails.
    pub fallback: Option<Box<Spec>>,
}

/// The live page's address is left out, since it holds the run's key.
impl std::fmt::Debug for Spec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let env: Vec<&str> = self.env.iter().map(|(k, _)| *k).collect();
        f.debug_struct("Spec")
            .field("program", &self.program)
            .field("args", &self.args)
            .field("env", &env)
            .field("on_focus", &self.on_focus)
            .field("fallback", &self.fallback)
            .finish()
    }
}

impl Spec {
    fn new(program: &'static str, args: Vec<String>) -> Spec {
        Spec {
            program,
            args,
            env: Vec::new(),
            on_focus: None,
            fallback: None,
        }
    }
}

/// What phonedriver does on a click, where the tool only reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Focus {
    /// `xdg-open` of this `file:` URL.
    Open(String),
    /// `wmctrl`, to the emulator window of this console port.
    Emulator(u16),
}

/// The tools beside the system's own that a click needs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tools {
    pub terminal_notifier: bool,
    pub wmctrl: bool,
    pub xdg_open: bool,
}

impl Tools {
    fn here() -> Tools {
        let found = |name: &str| crate::init::on_path(name).is_some();
        Tools {
            terminal_notifier: found("terminal-notifier"),
            wmctrl: found("wmctrl"),
            xdg_open: found("xdg-open"),
        }
    }
}

fn file_url(path: &Path) -> String {
    let mut url = "file://".to_string();
    for b in path.to_string_lossy().bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'.' | b'-' | b'_' | b'~' => {
                url.push(char::from(b));
            }
            _ => url.push_str(&format!("%{b:02X}")),
        }
    }
    url
}

/// terminal-notifier reads its arguments as macOS user defaults, where a value that starts like a property list or an
/// option is taken for one; it drops a leading backslash.
fn literal(value: &str) -> String {
    match value.starts_with(['[', '{', '(', '<', '-', '"', '\\']) {
        true => format!("\\{value}"),
        false => value.to_string(),
    }
}

const MAC_SCRIPT: [&str; 3] = [
    "on run argv",
    "display notification (item 1 of argv) with title (item 2 of argv)",
    "end run",
];

/// Windows PowerShell raises the toast under PowerShell's own app id, the one every Windows has. The two texts are
/// read from the environment and added as text nodes, which escape what they hold.
const WINDOWS_SCRIPT: &str = "$null = [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime]; \
$xml = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02); \
$text = $xml.GetElementsByTagName('text'); \
$null = $text.Item(0).AppendChild($xml.CreateTextNode($env:PHONEDRIVER_NOTICE_TITLE)); \
$null = $text.Item(1).AppendChild($xml.CreateTextNode($env:PHONEDRIVER_NOTICE_BODY)); \
$toast = [Windows.UI.Notifications.ToastNotification]::new($xml); \
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\WindowsPowerShell\\v1.0\\powershell.exe').Show($toast)";

/// Windows PowerShell as above, with the toast set to open the live page's address, read from the environment, when
/// it is clicked. A failure ends the script with an error so the plain toast is raised instead.
fn windows_linked_script() -> String {
    let (head, show) = WINDOWS_SCRIPT
        .split_once("$toast = ")
        .expect("the script builds the toast");
    format!(
        "$ErrorActionPreference = 'Stop'; {head}$xml.DocumentElement.SetAttribute('activationType', 'protocol'); \
$xml.DocumentElement.SetAttribute('launch', $env:PHONEDRIVER_NOTICE_URL); $toast = {show}"
    )
}

pub fn spec(os: Os, notice: &Notice, tools: Tools) -> Spec {
    match os {
        Os::Mac => {
            let plain = Spec::new(
                "osascript",
                MAC_SCRIPT
                    .iter()
                    .flat_map(|line| ["-e".to_string(), (*line).to_string()])
                    .chain(["--".to_string(), notice.body.clone(), notice.title.clone()])
                    .collect(),
            );
            let click = match (&notice.live, notice.window) {
                (Some(live), _) => ["-open".to_string(), file_url(&live.page)],
                (None, Some(Window::Simulator)) => [
                    "-activate".to_string(),
                    "com.apple.iphonesimulator".to_string(),
                ],
                _ => return plain,
            };
            if !tools.terminal_notifier {
                return plain;
            }
            let said = [
                "-title".to_string(),
                literal(&notice.title),
                "-message".to_string(),
                literal(&notice.body),
            ];
            Spec {
                fallback: Some(Box::new(plain)),
                ..Spec::new("terminal-notifier", said.into_iter().chain(click).collect())
            }
        }
        Os::Windows => {
            let toast = |script: &str| Spec {
                env: vec![
                    ("PHONEDRIVER_NOTICE_TITLE", notice.title.clone()),
                    ("PHONEDRIVER_NOTICE_BODY", notice.body.clone()),
                ],
                ..Spec::new(
                    "powershell.exe",
                    [
                        "-NoProfile",
                        "-NonInteractive",
                        "-WindowStyle",
                        "Hidden",
                        "-Command",
                        script,
                    ]
                    .map(String::from)
                    .to_vec(),
                )
            };
            let plain = toast(WINDOWS_SCRIPT);
            let Some(live) = &notice.live else {
                return plain;
            };
            let mut linked = toast(&windows_linked_script());
            linked
                .env
                .push(("PHONEDRIVER_NOTICE_URL", live.url.clone()));
            linked.fallback = Some(Box::new(plain));
            linked
        }
        Os::Linux => {
            let send = |action: bool| {
                let mut args = vec!["--app-name=phonedriver".to_string()];
                if action {
                    args.push("--action=focus=Focus".into());
                }
                args.extend(["--".into(), notice.title.clone(), notice.body.clone()]);
                Spec::new("notify-send", args)
            };
            let focus = match (&notice.live, notice.window) {
                (Some(live), _) if tools.xdg_open => Focus::Open(file_url(&live.page)),
                (_, Some(Window::Emulator(port))) if tools.wmctrl => Focus::Emulator(port),
                _ => return send(false),
            };
            Spec {
                on_focus: Some(focus),
                fallback: Some(Box::new(send(false))),
                ..send(true)
            }
        }
    }
}

/// The id of the emulator window with console port `port` in what `wmctrl -l` lists.
fn window_of(listing: &str, port: u16) -> Option<&str> {
    let ends = format!(":{port}");
    listing
        .lines()
        .filter(|l| l.contains("Android Emulator - ") && l.trim_end().ends_with(&ends))
        .find_map(|l| {
            l.split_whitespace()
                .next()
                .filter(|id| id.starts_with("0x"))
        })
}

/// Whether this process can reach a screen a person looks at, from the environment it started in. On Windows that
/// is a session other than 0: services and ssh logons run in session 0, which has no desktop, and a task started in
/// the person's own session has no `SESSIONNAME` either (seen on Windows 11 under the Task Scheduler). A Mac process
/// started over SSH has none of this person's: its notifications would show to whoever sits at that Mac.
pub fn has_session(os: Os, env: impl Fn(&str) -> Option<String>, interactive: bool) -> bool {
    let set = |name: &str| env(name).is_some_and(|v| !v.is_empty());
    match os {
        Os::Mac => !set("SSH_CONNECTION") && !set("SSH_TTY"),
        Os::Windows => interactive,
        Os::Linux => set("DISPLAY") || set("WAYLAND_DISPLAY") || set("DBUS_SESSION_BUS_ADDRESS"),
    }
}

/// `notice`, and on a Mac without terminal-notifier, the first time, what to install: a click on the plain notice
/// opens Script Editor.
fn hinted(os: Os, tools: Tools, notice: &Notice, told: &AtomicBool) -> Notice {
    let mut notice = notice.clone();
    if os == Os::Mac && !tools.terminal_notifier && !told.swap(true, Ordering::Relaxed) {
        notice.body.push_str(
            " (To open the device with a click instead of Script Editor, run `brew install terminal-notifier`.)",
        );
    }
    notice
}

/// Whether the person turned notifications off: `PHONEDRIVER_NOTIFY=off`, any case.
pub fn switched_off(env: impl Fn(&str) -> Option<String>) -> bool {
    env("PHONEDRIVER_NOTIFY").is_some_and(|v| v.trim().eq_ignore_ascii_case("off"))
}

type Sink = Box<dyn Fn(&Notice) + Send + Sync>;

/// Raises each need once. A daemon starts with none turned on; `phonedriver daemon` turns the desktop on, and a
/// test turns on a sink of its own.
#[derive(Default)]
pub struct Notifier {
    sink: OnceLock<Sink>,
    raised: Mutex<HashSet<(String, String)>>,
}

impl Notifier {
    pub fn to(&self, sink: impl Fn(&Notice) + Send + Sync + 'static) {
        let _ = self.sink.set(Box::new(sink));
    }

    /// Turns on the system's own tool, unless the person switched notifications off or this process has no screen to
    /// reach.
    pub fn to_the_desktop(&self) {
        let os = Os::here();
        let env = |name: &str| std::env::var(name).ok();
        if switched_off(env) || !has_session(os, env, interactive_session()) {
            return;
        }
        let tools = Tools::here();
        let told = AtomicBool::new(false);
        self.to(move |notice| start(spec(os, &hinted(os, tools, notice, &told), tools)));
    }

    /// Tells the person that `device` needs them for `need`, unless it has already, since the device last worked.
    pub fn raise(&self, device: &str, need: &str, notice: &Notice) {
        let Some(sink) = self.sink.get() else {
            return;
        };
        let fresh = self
            .raised
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((device.to_string(), need.to_string()));
        if fresh {
            sink(notice);
        }
    }

    /// The device answered: whatever it needed is done, and a later need raises again.
    pub fn clear(&self, device: &str) {
        self.raised
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(d, _)| d != device);
    }

    /// The one need `need` of `device` is over, though the device may still need something else.
    pub fn done(&self, device: &str, need: &str) {
        self.raised
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(device.to_string(), need.to_string()));
    }
}

/// The daemon's one place to tell a person: the notifier, the secrets to keep out of what it says, and the source
/// that names a device. `tell` returns at once; the name is looked up and the notice raised in a task of its own.
pub struct Desk {
    pub notifier: Notifier,
    secrets: std::sync::Arc<super::secrets::Secrets>,
    source: std::sync::Arc<dyn super::DeviceSource>,
    home: PathBuf,
}

impl Desk {
    pub fn new(
        source: std::sync::Arc<dyn super::DeviceSource>,
        secrets: std::sync::Arc<super::secrets::Secrets>,
        home: PathBuf,
    ) -> std::sync::Arc<Desk> {
        std::sync::Arc::new(Desk {
            notifier: Notifier::default(),
            secrets,
            source,
            home,
        })
    }

    /// `text` with every secret the daemon remembers masked, for a line that leaves the daemon by another door.
    pub fn masked(&self, text: &str) -> String {
        self.secrets.masked(text)
    }

    pub fn tell(self: &std::sync::Arc<Self>, device: &str, need: String, what: String) {
        let (desk, device) = (self.clone(), device.to_string());
        tokio::spawn(async move {
            let name = device_name(&*desk.source, &device).await;
            let notice = Notice {
                window: Window::of(&device),
                live: LiveLink::running(&desk.home).await,
                ..Notice::new(&name, &desk.secrets.masked(&what))
            };
            desk.notifier.raise(&device, &need, &notice);
        });
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn interactive_session() -> bool {
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    let mut session = 0u32;
    // SAFETY: both calls only read; `session` is a valid out parameter.
    let found = unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) };
    found != 0 && session != 0
}

#[cfg(not(windows))]
fn interactive_session() -> bool {
    false
}

/// How long a tool that reports a click is waited for; it is stopped then, and the notification can no longer focus.
const CLICK_WAIT: Duration = Duration::from_secs(600);
const CLICK_LOOK: Duration = Duration::from_millis(200);

fn command(program: &str) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Starts the tool and does not wait for it: a call is never held up by a notification. A thread sees it end.
fn start(spec: Spec) {
    std::thread::spawn(move || deliver(spec, CLICK_WAIT));
}

fn deliver(spec: Spec, wait: Duration) {
    let mut tool = command(spec.program);
    tool.args(&spec.args)
        .envs(spec.env.iter().map(|(k, v)| (*k, v)));
    if spec.on_focus.is_some() {
        tool.stdout(std::process::Stdio::piped());
    }
    let ended = tool.spawn().ok().and_then(|mut child| {
        let Some(focus) = &spec.on_focus else {
            return child.wait().ok().map(|s| s.success());
        };
        let started = std::time::Instant::now();
        while child.try_wait().ok()?.is_none() {
            if started.elapsed() >= wait {
                let _ = child.kill();
                let _ = child.wait();
                return Some(true);
            }
            std::thread::sleep(CLICK_LOOK);
        }
        let out = child.wait_with_output().ok()?;
        if String::from_utf8_lossy(&out.stdout)
            .lines()
            .any(|l| l.trim() == "focus")
        {
            act(focus);
        }
        Some(out.status.success())
    });
    if ended != Some(true)
        && let Some(plain) = spec.fallback
    {
        deliver(*plain, wait);
    }
}

fn act(focus: &Focus) {
    match focus {
        Focus::Open(url) => {
            let _ = command("xdg-open").arg(url).status();
        }
        Focus::Emulator(port) => {
            let listed = command("wmctrl")
                .arg("-l")
                .stdout(std::process::Stdio::piped())
                .output();
            let Ok(listed) = listed else { return };
            let listed = String::from_utf8_lossy(&listed.stdout);
            if let Some(id) = window_of(&listed, *port) {
                let _ = command("wmctrl").args(["-i", "-a", id]).status();
            }
        }
    }
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    fn recording() -> (Notifier, Arc<Mutex<Vec<Notice>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let notifier = Notifier::default();
        let log = seen.clone();
        notifier.to(move |n| log.lock().unwrap().push(n.clone()));
        (notifier, seen)
    }

    #[test]
    fn a_need_that_goes_on_is_raised_once() {
        let (n, seen) = recording();
        let notice = Notice::new("Pixel 9", "Unlock the device, then retry the command.");
        for _ in 0..10 {
            n.raise("android:a", "unlock", &notice);
        }
        assert_eq!(seen.lock().unwrap().len(), 1);
        assert_eq!(
            seen.lock().unwrap()[0].body,
            "Pixel 9: Unlock the device, then retry the command."
        );
    }

    #[test]
    fn a_device_that_worked_again_raises_its_next_need() {
        let (n, seen) = recording();
        let notice = Notice::new("Pixel 9", "Unlock it");
        n.raise("android:a", "unlock", &notice);
        n.clear("android:a");
        n.raise("android:a", "unlock", &notice);
        assert_eq!(seen.lock().unwrap().len(), 2);
    }

    #[test]
    fn two_devices_and_two_needs_each_raise_their_own() {
        let (n, seen) = recording();
        let notice = Notice::new("d", "x");
        n.raise("android:a", "unlock", &notice);
        n.raise("android:b", "unlock", &notice);
        n.raise("android:a", "trust", &notice);
        n.clear("android:b");
        assert_eq!(seen.lock().unwrap().len(), 3);
    }

    #[test]
    fn a_need_that_is_over_raises_again_while_the_device_has_another() {
        let (n, seen) = recording();
        let notice = Notice::new("d", "x");
        n.raise("android:a", "human", &notice);
        n.raise("android:a", "unlock", &notice);
        n.done("android:a", "human");
        n.raise("android:a", "human", &notice);
        n.raise("android:a", "unlock", &notice);
        assert_eq!(seen.lock().unwrap().len(), 3);
    }

    #[test]
    fn a_daemon_with_no_sink_raises_nothing_and_fails_nothing() {
        let n = Notifier::default();
        n.raise("android:a", "unlock", &Notice::new("d", "x"));
        n.clear("android:a");
    }

    #[test]
    fn the_notice_is_one_clean_line_that_ends_where_it_is_cut() {
        let hostile = "Pixel \"9\"\n\u{1b}[31m; rm -rf ~ #";
        let notice = Notice::new(hostile, "unlock");
        assert!(!notice.body.chars().any(char::is_control), "{notice:?}");
        let long = Notice::new(&"n".repeat(500), "unlock");
        assert_eq!(long.body.chars().count(), BODY_CHARS);
        assert!(long.body.ends_with('…'));
    }

    fn hostile() -> Notice {
        Notice::new(
            "Pixel') & calc.exe; $(touch /tmp/pwned) \"; do shell script \"touch /tmp/pwned\" -- -x",
            "sign in to the bank app",
        )
    }

    #[test]
    fn a_name_with_quotes_runs_nothing_on_a_mac() {
        let notice = hostile();
        let s = spec(Os::Mac, &notice, Tools::default());
        let at = s.args.iter().position(|a| a == "--").unwrap();
        assert_eq!(
            &s.args[at + 1..],
            [notice.body.clone(), notice.title.clone()],
            "the texts are the last two arguments, after `--`"
        );
        let code: Vec<&String> = s.args[..at].iter().filter(|a| *a != "-e").collect();
        assert_eq!(code.len(), MAC_SCRIPT.len());
        assert!(code.iter().all(|line| !line.contains("touch")));
        assert!(s.env.is_empty());
    }

    #[test]
    fn a_name_with_quotes_runs_nothing_on_windows() {
        let notice = hostile();
        let s = spec(Os::Windows, &notice, Tools::default());
        assert!(
            s.args
                .iter()
                .all(|a| !a.contains("calc") && !a.contains("touch"))
        );
        assert!(
            s.env
                .contains(&("PHONEDRIVER_NOTICE_BODY", notice.body.clone()))
        );
        assert!(!WINDOWS_SCRIPT.contains('"'));
    }

    #[test]
    fn a_name_with_quotes_runs_nothing_on_linux() {
        let notice = hostile();
        let s = spec(Os::Linux, &notice, Tools::default());
        let at = s.args.iter().position(|a| a == "--").unwrap();
        assert_eq!(&s.args[at + 1..], [notice.title, notice.body]);
    }

    const ALL: Tools = Tools {
        terminal_notifier: true,
        wmctrl: true,
        xdg_open: true,
    };

    fn on(id: &str, live: bool) -> Notice {
        Notice {
            window: Window::of(id),
            live: live.then(|| LiveLink {
                url: "http://127.0.0.1:4100/#k=0a1b2c".into(),
                page: PathBuf::from("/home/a b/.phonedriver/live-focus.html"),
            }),
            ..hostile()
        }
    }

    const PAGE_URL: &str = "file:///home/a%20b/.phonedriver/live-focus.html";

    #[test]
    fn a_device_id_names_its_window_on_this_computer() {
        assert_eq!(Window::of("sim:B3FA"), Some(Window::Simulator));
        assert_eq!(
            Window::of("android:emulator-5556"),
            Some(Window::Emulator(5556))
        );
        assert_eq!(
            Window::of("android:emulator-5556+b"),
            Some(Window::Emulator(5556))
        );
        for phone in ["android:R5CT1", "ios:00008110", "android:emulator-x", "d"] {
            assert_eq!(Window::of(phone), None, "{phone}");
        }
    }

    #[test]
    fn a_mac_with_terminal_notifier_focuses_and_without_it_shows_the_plain_notice() {
        let plain = spec(Os::Mac, &on("sim:A", false), Tools::default());
        assert_eq!((plain.program, &plain.fallback), ("osascript", &None));

        let s = spec(Os::Mac, &on("sim:A", false), ALL);
        assert_eq!(s.program, "terminal-notifier");
        let body = hostile().body;
        assert_eq!(
            s.args,
            [
                "-title",
                TITLE,
                "-message",
                &body,
                "-activate",
                "com.apple.iphonesimulator"
            ]
        );
        assert_eq!(s.fallback.as_deref(), Some(&plain));

        let s = spec(Os::Mac, &on("android:emulator-5554", true), ALL);
        assert_eq!(&s.args[4..], ["-open", PAGE_URL]);
        assert!(s.args.iter().all(|a| !a.contains("#k=") && a != "-execute"));

        for nothing in [
            on("android:emulator-5554", false),
            on("ios:00008110", false),
        ] {
            assert_eq!(spec(Os::Mac, &nothing, ALL).program, "osascript");
        }
    }

    #[test]
    fn terminal_notifier_is_given_a_text_that_starts_like_a_list_as_text() {
        let notice = Notice {
            window: Some(Window::Simulator),
            ..Notice::new("[x] -execute", "unlock")
        };
        let s = spec(Os::Mac, &notice, ALL);
        assert_eq!(s.args[3], "\\[x] -execute: unlock");
        assert_eq!(literal("-execute"), "\\-execute");
        assert_eq!(literal("Pixel 9: unlock"), "Pixel 9: unlock");
    }

    #[test]
    fn linux_offers_focus_only_where_a_click_can_be_acted_on() {
        let notice = on("android:emulator-5554", false);
        let s = spec(Os::Linux, &notice, ALL);
        assert_eq!(s.program, "notify-send");
        assert_eq!(s.args[1], "--action=focus=Focus");
        assert!(matches!(s.on_focus, Some(Focus::Emulator(5554))));
        let plain = s.fallback.as_deref().unwrap();
        assert!(plain.on_focus.is_none() && !plain.args.iter().any(|a| a.starts_with("--action")));
        assert_eq!(
            &plain.args[plain.args.len() - 2..],
            [notice.title, notice.body]
        );

        let s = spec(Os::Linux, &on("android:emulator-5554", true), ALL);
        assert!(matches!(&s.on_focus, Some(Focus::Open(url)) if url == PAGE_URL));

        for (notice, tools) in [
            (on("android:emulator-5554", true), Tools::default()),
            (on("sim:A", false), ALL),
            (on("android:R5CT1", false), ALL),
        ] {
            let s = spec(Os::Linux, &notice, tools);
            assert!(s.on_focus.is_none() && s.fallback.is_none() && s.args.len() == 4);
        }
    }

    #[test]
    fn windows_opens_the_live_page_on_a_click_and_the_address_is_never_part_of_the_script() {
        let s = spec(Os::Windows, &on("android:emulator-5554", true), ALL);
        let script = s.args.last().unwrap();
        assert!(script.contains("SetAttribute('launch', $env:PHONEDRIVER_NOTICE_URL)"));
        assert!(script.contains("'protocol'") && !script.contains('"'));
        assert!(
            s.args
                .iter()
                .all(|a| !a.contains("#k=") && !a.contains("calc"))
        );
        assert!(s.env.contains(&(
            "PHONEDRIVER_NOTICE_URL",
            "http://127.0.0.1:4100/#k=0a1b2c".into()
        )));
        assert!(!format!("{s:?}").contains("0a1b2c"));
        let plain = s.fallback.as_deref().unwrap();
        assert_eq!(
            plain,
            &spec(Os::Windows, &on("android:emulator-5554", false), ALL)
        );
        assert_eq!(plain.args.last().unwrap(), WINDOWS_SCRIPT);
    }

    #[test]
    fn the_emulator_window_is_the_one_whose_title_ends_in_its_port() {
        let listing = "0x01 0 host Terminal :5554\n\
                       0x02 0 host Android Emulator - Pixel:15554\n\
                       0x03 0 host Android Emulator - Pixel_API_37:5554\n";
        assert_eq!(window_of(listing, 5554), Some("0x03"));
        assert_eq!(window_of(listing, 5556), None);
    }

    #[test]
    fn a_link_is_read_only_when_it_is_the_live_page_s_own_address() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        assert!(LiveLink::read(home).is_none());
        LiveLink::write(home, "http://127.0.0.1:4100/#k=0a1b").unwrap();
        let written = LiveLink::write(home, "http://127.0.0.1:4101/#k=0c2d").unwrap();
        let (read, port) = LiveLink::read(home).unwrap();
        assert_eq!((&read.url, port), (&written.url, 4101));
        assert!(!format!("{read:?}").contains("0c2d"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&read.page).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        for other in [
            "http://10.0.0.2:4100/#k=0a",
            "http://127.0.0.1:4100/#k=",
            "http://127.0.0.1:4100/#k=$(x)",
            "http://127.0.0.1:x/#k=0a",
            "javascript:alert(1)",
        ] {
            LiveLink::write(home, other).unwrap();
            assert!(LiveLink::read(home).is_none(), "{other}");
        }
    }

    #[tokio::test]
    async fn concurrent_live_links_do_not_clobber_each_other() {
        let dir = tempfile::tempdir().unwrap();
        let first = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let second = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let p1 = first.local_addr().unwrap().port();
        let p2 = second.local_addr().unwrap().port();
        let l1 = LiveLink::write_named(
            dir.path(),
            "live-focus-1001.html",
            &format!("http://127.0.0.1:{p1}/#k=0a"),
        )
        .unwrap();
        let l2 = LiveLink::write_named(
            dir.path(),
            "live-focus-1002.html",
            &format!("http://127.0.0.1:{p2}/#k=0b"),
        )
        .unwrap();
        assert!(l1.page.exists() && l2.page.exists());
        drop(second);
        let picked = LiveLink::running(dir.path()).await.unwrap();
        assert_eq!(picked.page, std::path::absolute(&l1.page).unwrap());
    }

    #[tokio::test]
    async fn a_link_counts_only_while_its_page_answers() {
        let dir = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        LiveLink::write(dir.path(), &format!("http://127.0.0.1:{port}/#k=0a")).unwrap();
        assert!(LiveLink::running(dir.path()).await.is_some());
        // Not a dropped listener: macOS marks a new socket close-on-exec after making it, so a tool another test
        // spawns in between keeps the listener open (25 of 100 runs of this module).
        let quiet = tokio::net::TcpSocket::new_v4().unwrap();
        quiet.bind(([127, 0, 0, 1], 0).into()).unwrap();
        let port = quiet.local_addr().unwrap().port();
        LiveLink::write(dir.path(), &format!("http://127.0.0.1:{port}/#k=0a")).unwrap();
        assert!(LiveLink::running(dir.path()).await.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_tool_that_fails_or_is_missing_gives_way_to_the_plain_one_and_a_slow_one_is_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let mark = dir.path().join("plain ran");
        let touch = Spec::new("touch", vec![mark.to_string_lossy().into_owned()]);
        let with = |first: Spec| Spec {
            fallback: Some(Box::new(touch.clone())),
            ..first
        };
        for fails in ["false", "phonedriver-no-such-tool"] {
            deliver(with(Spec::new(fails, Vec::new())), CLICK_WAIT);
            assert!(std::fs::remove_file(&mark).is_ok(), "{fails}");
        }
        deliver(with(Spec::new("true", Vec::new())), CLICK_WAIT);
        assert!(!mark.exists());
        let slow = Spec {
            on_focus: Some(Focus::Emulator(1)),
            ..Spec::new("sleep", vec!["30".into()])
        };
        let started = std::time::Instant::now();
        deliver(with(slow), Duration::from_millis(300));
        assert!(started.elapsed() < Duration::from_secs(10) && !mark.exists());
    }

    #[test]
    fn a_session_is_looked_for_where_each_system_keeps_one() {
        let none = |_: &str| None;
        let only = |name: &'static str| move |n: &str| (n == name).then(|| "x".to_string());
        assert!(has_session(Os::Mac, none, false));
        assert!(!has_session(Os::Windows, none, false));
        assert!(has_session(Os::Windows, none, true));
        assert!(!has_session(Os::Linux, none, false));
        assert!(has_session(Os::Linux, only("WAYLAND_DISPLAY"), false));
        assert!(has_session(
            Os::Linux,
            only("DBUS_SESSION_BUS_ADDRESS"),
            false
        ));
    }

    /// A daemon started over SSH on a Mac does not pop notifications onto whoever sits at that Mac (decision D1178).
    #[test]
    fn a_mac_reached_over_ssh_has_no_screen_of_this_persons() {
        for name in ["SSH_CONNECTION", "SSH_TTY"] {
            let env = |n: &str| (n == name).then(|| "x".to_string());
            assert!(!has_session(Os::Mac, env, false), "{name}");
        }
        assert!(has_session(Os::Mac, |_: &str| None, false));
    }

    /// Without terminal-notifier a click on a Mac notification opens Script Editor: the first notice says what to
    /// install, and no later one repeats it (decision D1178).
    #[test]
    fn a_mac_without_terminal_notifier_is_told_once_what_to_install() {
        let said = std::sync::atomic::AtomicBool::new(false);
        let notice = Notice::new("Pixel 9", "Unlock it.");
        let first = hinted(Os::Mac, Tools::default(), &notice, &said);
        assert!(
            first.body.contains("brew install terminal-notifier"),
            "{}",
            first.body
        );
        assert!(first.body.starts_with(&notice.body));
        assert_eq!(hinted(Os::Mac, Tools::default(), &notice, &said), notice);
        let unsaid = std::sync::atomic::AtomicBool::new(false);
        assert_eq!(hinted(Os::Mac, ALL, &notice, &unsaid), notice);
        assert_eq!(
            hinted(Os::Linux, Tools::default(), &notice, &unsaid),
            notice
        );
    }

    #[test]
    fn off_is_the_one_word_that_turns_it_off() {
        let set =
            |v: &'static str| move |n: &str| (n == "PHONEDRIVER_NOTIFY").then(|| v.to_string());
        assert!(switched_off(set("off")));
        assert!(switched_off(set(" OFF ")));
        assert!(!switched_off(set("on")));
        assert!(!switched_off(|_| None));
    }

    #[test]
    #[ignore = "raises a real notification on this computer"]
    fn a_real_notification_for_a_hostile_name_is_raised_and_runs_nothing() {
        let canary = std::env::temp_dir().join("pd-human-pwned");
        let _ = std::fs::remove_file(&canary);
        let notifier = Notifier::default();
        notifier.to_the_desktop();
        let name = format!(
            "Pixel \"9\") ; touch {} ; (\" $(touch {}) `touch {}`",
            canary.display(),
            canary.display(),
            canary.display()
        );
        notifier.raise(
            "live",
            "human",
            &Notice::new(&name, "sign in to the bank app"),
        );
        std::thread::sleep(std::time::Duration::from_secs(20));
        assert!(!canary.exists(), "the name ran a command");
    }
}
