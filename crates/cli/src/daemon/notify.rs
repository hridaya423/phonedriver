//! Desktop notifications for the moments a phone needs a person (decision D164).
//!
//! The daemon calls `Notifier::raise` where a call ends in a state only a person can leave. It returns at once: the
//! system's own tool is started and never waited for, and a system with no tool gets nothing and fails nothing.

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

pub const TITLE: &str = "phonedriver needs you";

const BODY_CHARS: usize = 200;

/// What the person reads: the device and what is needed there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub body: String,
}

impl Notice {
    pub fn new(device: &str, what: &str) -> Notice {
        Notice {
            title: TITLE.into(),
            body: clean(&format!("{device}: {what}"), BODY_CHARS),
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    pub program: &'static str,
    pub args: Vec<String>,
    pub env: Vec<(&'static str, String)>,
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

pub fn spec(os: Os, notice: &Notice) -> Spec {
    match os {
        Os::Mac => Spec {
            program: "osascript",
            args: MAC_SCRIPT
                .iter()
                .flat_map(|line| ["-e".to_string(), (*line).to_string()])
                .chain(["--".to_string(), notice.body.clone(), notice.title.clone()])
                .collect(),
            env: Vec::new(),
        },
        Os::Windows => Spec {
            program: "powershell.exe",
            args: [
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                WINDOWS_SCRIPT,
            ]
            .map(String::from)
            .to_vec(),
            env: vec![
                ("PHONEDRIVER_NOTICE_TITLE", notice.title.clone()),
                ("PHONEDRIVER_NOTICE_BODY", notice.body.clone()),
            ],
        },
        Os::Linux => Spec {
            program: "notify-send",
            args: vec![
                "--app-name=phonedriver".into(),
                "--".into(),
                notice.title.clone(),
                notice.body.clone(),
            ],
            env: Vec::new(),
        },
    }
}

/// Whether this process can reach a screen a person looks at, from the environment it started in. On Windows that
/// is a session other than 0: services and ssh logons run in session 0, which has no desktop, and a task started in
/// the person's own session has no `SESSIONNAME` either (seen on Windows 11 under the Task Scheduler).
pub fn has_session(os: Os, env: impl Fn(&str) -> Option<String>, interactive: bool) -> bool {
    let set = |name: &str| env(name).is_some_and(|v| !v.is_empty());
    match os {
        Os::Mac => true,
        Os::Windows => interactive,
        Os::Linux => set("DISPLAY") || set("WAYLAND_DISPLAY") || set("DBUS_SESSION_BUS_ADDRESS"),
    }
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
        self.to(move |notice| start(&spec(os, notice)));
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
}

impl Desk {
    pub fn new(
        source: std::sync::Arc<dyn super::DeviceSource>,
        secrets: std::sync::Arc<super::secrets::Secrets>,
    ) -> std::sync::Arc<Desk> {
        std::sync::Arc::new(Desk {
            notifier: Notifier::default(),
            secrets,
            source,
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
            let notice = Notice::new(&name, &desk.secrets.masked(&what));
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

/// Starts the tool and does not wait for it: a call is never held up by a notification. A thread reaps the child.
fn start(spec: &Spec) {
    let mut command = std::process::Command::new(spec.program);
    command
        .args(&spec.args)
        .envs(spec.env.iter().map(|(k, v)| (*k, v)))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    if let Ok(mut child) = command.spawn() {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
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
        let s = spec(Os::Mac, &notice);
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
        let s = spec(Os::Windows, &notice);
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
        let s = spec(Os::Linux, &notice);
        let at = s.args.iter().position(|a| a == "--").unwrap();
        assert_eq!(&s.args[at + 1..], [notice.title, notice.body]);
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
