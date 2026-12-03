//! `phonedriver watch-phone` (decisions D729 to D736): looks at one device again and again and runs a program of the
//! person's each time the condition comes true. Looking is the daemon's `sense` read; deciding that something is new
//! is here.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use phonedriver_core::notice::Notice;
use phonedriver_core::render::{json_safe, plural, quote};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use crate::client::{Client, Failure, daemon_env};
use crate::daemon::socket;
use crate::wire::{NoticeCondition, Target};

const LOOK_EVERY: Duration = Duration::from_millis(400);
// A window caught while it opens can list nothing for one read (see `only_lost_lines`), so one miss is not "gone".
const GONE_AFTER: u32 = 2;
// A read of an API 37 emulator's home screen took 1.5 to 1.9 s, so an app left for 2 s was missed by one look only.
const AWAY_FOR: Duration = Duration::from_secs(1);
// The daemon runs a dropped look once more (D697). With adb drops 1.2 s apart the second came in the look run again or
// while the screen stream was coming back, and ended a watch within 30 drops.
const UNANSWERED_FOR: Duration = Duration::from_secs(10);
// Windows refuses a variable over 32,767 UTF-16 units, and Linux one over 128 KB.
const VARIABLE_UNITS: usize = 30_000;
const LAST_RUN_GETS: Duration = Duration::from_secs(1);
const GOODBYE_GETS: Duration = Duration::from_secs(1);

/// What one look reads.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Look {
    Notification(NoticeCondition),
    /// A text to be on screen, matched as `wait` matches it.
    Text(Target),
    /// An app, by name or id, to be in front.
    App(String),
    /// The watching ended: the device's connection is dropped when no session holds the device.
    Done,
}

/// One `sense` call.
#[derive(Debug, Clone, Deserialize)]
pub struct SenseParams {
    pub look: Look,
}

/// One thing a look found that meets the condition.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Sighting {
    /// The platform's name for a notification; empty for a text or an app.
    pub key: String,
    pub app: String,
    pub app_name: String,
    pub title: Option<String>,
    pub text: Option<String>,
    /// When a notification was posted, on the device's clock; 0 for a text or an app.
    pub posted_ms: u64,
    pub ongoing: bool,
}

/// What one look found.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Sensed {
    pub device: String,
    /// The name of the app the condition names.
    pub of: Option<String>,
    /// The device's clock for a notification look.
    pub now_ms: u64,
    /// The device could not say, so this look counts for nothing.
    pub unread: bool,
    pub seen: Vec<Sighting>,
    /// The apps a look at every notification cannot hear.
    #[serde(default)]
    pub withheld: Vec<Unheard>,
}

/// An app with notifications up whose words are withheld (decision D858).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unheard {
    pub app: String,
    pub why: String,
}

/// Tells what is new from one look to the next, so a condition fires once each time it comes true.
#[derive(Debug, Default)]
pub struct Edges {
    began_ms: Option<u64>,
    /// Every post seen, by its key and the time the device gave it.
    had: HashSet<(String, u64)>,
    /// The keys up at the last look, each with its app.
    up: HashMap<String, String>,
    armed: Option<bool>,
    missed: u32,
    seen_at: Option<Instant>,
}

impl Edges {
    /// The notifications of this look that were posted since the first one and have not been seen, oldest first. A post
    /// is new once, however often it leaves the list and comes back: on Android 8 and 9 one app can have another's
    /// notifications withheld and then listed again (decision D994). An ongoing notification (a download, a call) posts
    /// itself over and over, so it is new only when its key was not up.
    pub fn notices(&mut self, sensed: &Sensed) -> Vec<Sighting> {
        let first = self.began_ms.is_none();
        let began = *self.began_ms.get_or_insert(sensed.now_ms);
        let mut new = Vec::new();
        for s in sensed.seen.iter().rev() {
            let unseen = self.had.insert((s.key.clone(), s.posted_ms));
            let rewritten = s.ongoing && self.up.contains_key(&s.key);
            if !first && unseen && s.posted_ms >= began && !rewritten {
                new.push(s.clone());
            }
        }
        // Whether a withheld app's notifications are still up cannot be told, so they count as up.
        self.up
            .retain(|_, app| sensed.withheld.iter().any(|w| w.app == *app));
        self.up
            .extend(sensed.seen.iter().map(|s| (s.key.clone(), s.app.clone())));
        new
    }

    /// The first sighting, when the text or the app has come after a time without it. With `one_miss_tells` a miss is
    /// something else seen in its place, so one is enough once a second has passed since the last sighting.
    pub fn level(
        &mut self,
        sensed: &Sensed,
        now: Instant,
        one_miss_tells: bool,
    ) -> Option<Sighting> {
        if sensed.unread {
            return None;
        }
        let Some(found) = sensed.seen.first() else {
            self.missed += 1;
            let long_gone = one_miss_tells
                && self
                    .seen_at
                    .is_some_and(|at| now.duration_since(at) >= AWAY_FOR);
            if self.armed.is_none() || self.missed >= GONE_AFTER || long_gone {
                self.armed = Some(true);
            }
            return None;
        };
        self.missed = 0;
        self.seen_at = Some(now);
        (self.armed.replace(false) == Some(true)).then(|| found.clone())
    }
}

/// The condition `--on` names, with the app `--app` keeps notifications to.
pub fn condition(on: &str, app: Option<&str>) -> Result<Look, String> {
    let (kind, rest) = match on.split_once(':') {
        Some((kind, rest)) => (kind, Some(rest.trim())),
        None => (on, None),
    };
    let look = match (kind, rest) {
        ("notification", pattern) => Look::Notification(NoticeCondition {
            pattern: pattern.unwrap_or_default().to_string(),
            app: app.map(str::to_string),
        }),
        ("text", Some(words)) if !words.is_empty() => Look::Text(Target::Text {
            text: words.to_string(),
            role: None,
        }),
        ("app", Some(name)) if !name.is_empty() => Look::App(name.to_string()),
        _ => {
            return Err(format!(
                "`--on` takes `notification`, `notification:<text>` (A|B for either), `text:<words>` or `app:<name or id>`, not `{on}`"
            ));
        }
    };
    if app.is_some() && !matches!(look, Look::Notification(_)) {
        return Err("`--app` goes with `--on notification`: it keeps one app's notifications; to watch for an app to come to the front use `--on app:<name>`".into());
    }
    Ok(look)
}

/// The file `--run` names, found as a shell would find it. It is started directly, with no shell between, so on
/// Windows it must be a program: `cmd.exe` would expand a variable holding a notification's words into the command
/// line of a `.bat` file.
pub fn program(given: &str) -> Result<PathBuf, String> {
    let path = Path::new(given);
    if cfg!(windows)
        && path
            .extension()
            .is_some_and(|e| !e.eq_ignore_ascii_case("exe") && !e.eq_ignore_ascii_case("com"))
    {
        return Err(format!(
            "`--run {given}`: Windows starts only .exe and .com programs directly, and a .bat or .cmd file would let cmd.exe read a notification's words as commands. Name the script's interpreter, as in `--run powershell -- -File hook.ps1`"
        ));
    }
    let by_path = path.is_absolute() || path.components().count() > 1;
    let folders: Vec<PathBuf> = match by_path {
        true => vec![PathBuf::new()],
        false => std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).collect(),
    };
    let mut found = folders.iter().map(|folder| {
        let at = folder.join(path);
        match cfg!(windows) && at.extension().is_none() {
            true => at.with_extension("exe"),
            false => at,
        }
    });
    if let Some(file) = found.find(|f| runs(f)) {
        return Ok(file);
    }
    if by_path && path.is_file() {
        return Err(format!(
            "`--run {given}` is not executable: `chmod +x {given}`, or name its interpreter, as in `--run sh -- {given}`"
        ));
    }
    let here = match !by_path && path.is_file() {
        true => format!("; write `--run ./{given}` for the file in this folder"),
        false => String::new(),
    };
    Err(format!(
        "no program `{given}`{}{here}",
        if by_path { "" } else { " in PATH" }
    ))
}

#[cfg(unix)]
fn runs(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn runs(file: &Path) -> bool {
    file.is_file()
}

/// What `watch-phone` was asked.
pub struct Args {
    pub on: String,
    pub app: Option<String>,
    pub run: String,
    pub args: Vec<String>,
}

/// One time the condition came true, with what the program is given.
struct Firing {
    n: u32,
    device: String,
    kind: &'static str,
    found: Sighting,
    time_ms: u64,
}

impl Firing {
    fn variables(&self) -> [(&'static str, String); 7] {
        let word = |w: &Option<String>| w.clone().unwrap_or_default();
        [
            ("PHONEDRIVER_DEVICE", self.device.clone()),
            ("PHONEDRIVER_WATCH_KIND", self.kind.to_string()),
            ("PHONEDRIVER_WATCH_APP", self.found.app.clone()),
            ("PHONEDRIVER_WATCH_APP_NAME", self.found.app_name.clone()),
            ("PHONEDRIVER_WATCH_TITLE", word(&self.found.title)),
            ("PHONEDRIVER_WATCH_TEXT", word(&self.found.text)),
            ("PHONEDRIVER_WATCH_TIME_MS", self.time_ms.to_string()),
        ]
        .map(|(name, value)| (name, variable(&value)))
    }

    fn line(&self, now_ms: u64) -> String {
        let what = match self.kind {
            "notification" => notice_of(&self.found).line(&self.found.app_name, now_ms),
            "text" => {
                let text = self.found.text.as_deref().unwrap_or_default();
                match self.found.app_name.as_str() {
                    "" => format!("{} is on screen", quote(text)),
                    app => format!("{} is on screen in {app}", quote(text)),
                }
            }
            _ => format!("{} came to the front", self.found.app_name),
        };
        format!("fired {} · {what}", self.n)
    }

    fn event(&self) -> Value {
        json!({"event": "fired", "n": self.n, "kind": self.kind, "app": self.found.app,
               "app_name": self.found.app_name, "title": self.found.title, "text": self.found.text,
               "time_ms": self.time_ms})
    }
}

fn notice_of(s: &Sighting) -> Notice {
    Notice {
        key: s.key.clone(),
        package: s.app.clone(),
        title: s.title.clone(),
        text: s.text.clone(),
        posted_ms: s.posted_ms,
        ongoing: s.ongoing,
    }
}

/// A value an environment variable can hold: no NUL, and short enough for every system.
fn variable(value: &str) -> String {
    let mut units = 0;
    value
        .chars()
        .filter(|c| *c != '\0')
        .take_while(|c| {
            units += c.len_utf16();
            units <= VARIABLE_UNITS
        })
        .collect()
}

fn print(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn print_event(event: &Value) {
    print(&json_safe(&event.to_string()));
}

/// Says each app that has become one the watch cannot hear since the last look: it is never passed off as silent.
fn say_unheard(sensed: &Sensed, said: &mut HashSet<String>, json_out: bool) {
    for w in &sensed.withheld {
        if said.contains(&w.app) {
            continue;
        }
        match json_out {
            true => print_event(&json!({"event": "withheld", "app": w.app, "why": w.why})),
            false => print(&format!("withheld · {} · nothing of it fires", w.why)),
        }
    }
    *said = sensed.withheld.iter().map(|w| w.app.clone()).collect();
}

fn watching_line(look: &Look, first: &Sensed, run: &str) -> String {
    let of = first.of.as_deref();
    let (what, already) = match look {
        Look::Notification(n) => {
            let words: Vec<String> = n
                .pattern
                .split('|')
                .filter(|w| !w.is_empty())
                .map(quote)
                .collect();
            let mut what = "a notification".to_string();
            if let Some(app) = of {
                what.push_str(&format!(" from {app}"));
            }
            if !words.is_empty() {
                what.push_str(&format!(" with {}", words.join(" or ")));
            }
            let up = first.seen.len();
            let does = if up == 1 { "does" } else { "do" };
            (
                what,
                (up > 0).then(|| format!("{up} up now, which {does} not fire")),
            )
        }
        Look::Text(Target::Text { text, .. }) => (
            format!("{} to be on screen", quote(text)),
            (!first.seen.is_empty())
                .then(|| "on screen now: fires when it has gone and come back".to_string()),
        ),
        _ => (
            format!("{} to come to the front", of.unwrap_or_default()),
            (!first.seen.is_empty()).then(|| "in front now: fires when it comes back".to_string()),
        ),
    };
    let mut line = format!(
        "watching {} for {what} · each firing runs {run}",
        first.device
    );
    if let Some(already) = already {
        line.push_str(&format!(" · {already}"));
    }
    line.push_str(" · Ctrl-C stops");
    line
}

#[derive(Default)]
struct Progress {
    stopping: AtomicBool,
    /// The firing whose program runs now; 0 when none does.
    running: AtomicU32,
    started: AtomicU32,
}

/// Runs the program once for each firing, one at a time in the order they came, so two runs never drive the phone at
/// once.
async fn run_each(
    mut firings: mpsc::UnboundedReceiver<Firing>,
    program: PathBuf,
    args: Args,
    json_out: bool,
    progress: Arc<Progress>,
) {
    while let Some(firing) = firings.recv().await {
        if progress.stopping.load(Ordering::SeqCst) {
            break;
        }
        progress.started.fetch_add(1, Ordering::SeqCst);
        progress.running.store(firing.n, Ordering::SeqCst);
        let mut command = tokio::process::Command::new(&program);
        command
            .args(&args.args)
            .env_clear()
            .envs(daemon_env(std::env::vars_os()))
            .envs(firing.variables())
            .stdin(Stdio::null());
        // A terminal's Ctrl-C goes to every process of its foreground group: stopping the watch is not for the
        // program, which may be halfway through driving the phone.
        #[cfg(unix)]
        command.process_group(0);
        #[cfg(windows)]
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP);
        if json_out {
            command.stdout(Stdio::from(std::io::stderr()));
        }
        let failed = match command.status().await {
            Ok(status) if status.success() => None,
            Ok(status) => Some(status.code().map_or_else(
                || "was ended by a signal".to_string(),
                |code| format!("exited {code}"),
            )),
            Err(e) => Some(format!("did not start: {e}")),
        };
        progress.running.store(0, Ordering::SeqCst);
        if let Some(failed) = failed {
            match json_out {
                true => print_event(&json!({"event": "failed", "n": firing.n, "why": failed})),
                false => print(&format!("firing {}: {} {failed}", firing.n, args.run)),
            }
        }
    }
}

/// Ends when the person asks the watching to stop: Ctrl-C, or a request to terminate (Ctrl-Break on Windows). Both are
/// heard from the moment this is called until the process ends.
fn listen() -> std::io::Result<watch::Receiver<bool>> {
    let (tell, asked) = watch::channel(false);
    #[cfg(unix)]
    let (mut first, mut second) = {
        use tokio::signal::unix::{SignalKind, signal};
        (
            signal(SignalKind::interrupt())?,
            signal(SignalKind::terminate())?,
        )
    };
    // Windows ends the process at a console event nobody listens for, so these are never dropped.
    #[cfg(windows)]
    let (mut first, mut second) = (
        tokio::signal::windows::ctrl_c()?,
        tokio::signal::windows::ctrl_break()?,
    );
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = first.recv() => {}
                _ = second.recv() => {}
            }
            tell.send_replace(true);
        }
    });
    Ok(asked)
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

async fn look(client: &mut Client, device: &str, look: &Look) -> Result<Sensed, Failure> {
    let reply = client
        .call("sense", json!({"device": device, "look": look}))
        .await?;
    serde_json::from_value(reply)
        .map_err(|e| Failure::Local(format!("the daemon sent a look that cannot be read: {e}")))
}

/// What a watch has come to, kept outside the looking so that a stop or an error can end it at any point.
#[derive(Default)]
struct Watched {
    /// The device, once a look at it may have connected it.
    device: Option<String>,
    watching: bool,
    fired: u32,
    progress: Arc<Progress>,
}

impl Watched {
    /// Looks until something fails.
    async fn look_on(
        &mut self,
        session: &str,
        device: Value,
        args: Args,
        hidden: bool,
        json_out: bool,
    ) -> Result<Infallible, Failure> {
        let watched = condition(&args.on, args.app.as_deref()).map_err(Failure::Local)?;
        let program = program(&args.run).map_err(Failure::Local)?;
        if hidden {
            return Err(Failure::Local(
                "`watch-phone` watches the phone's own screen, so it takes no `--display hidden`"
                    .into(),
            ));
        }
        let mut client = Client::connect(session.to_string()).await?;
        let resolved = client.call("device", device).await?;
        let id = resolved["device"].as_str().unwrap_or_default().to_string();
        if id.starts_with("ios:") || id.contains('/') {
            return Err(Failure::Local(format!(
                "`watch-phone` is proven on Android emulators and iOS Simulators and not yet on an iPhone or iPad or through a farm host, so it does not run on {id}"
            )));
        }
        self.device = Some(id.clone());
        let first = look(&mut client, &id, &watched).await?;
        let mut edges = Edges::default();
        let one_miss_tells = matches!(watched, Look::App(_));
        let notifications = matches!(watched, Look::Notification(_));
        if notifications {
            edges.notices(&first);
        } else {
            edges.level(&first, Instant::now(), one_miss_tells);
        }
        match json_out {
            true => print_event(&json!({"event": "watching", "device": id, "on": args.on})),
            false => print(&watching_line(&watched, &first, &args.run)),
        }
        let mut unheard = HashSet::new();
        say_unheard(&first, &mut unheard, json_out);
        self.watching = true;
        let kind = match watched {
            Look::Notification(_) => "notification",
            Look::Text(_) => "text",
            _ => "app",
        };
        let (firings, queued) = mpsc::unbounded_channel();
        tokio::spawn(run_each(
            queued,
            program,
            args,
            json_out,
            self.progress.clone(),
        ));
        let mut unanswered = None;
        loop {
            tokio::time::sleep(LOOK_EVERY).await;
            let sensed = match look(&mut client, &id, &watched).await {
                // A transport error, or a device gone. A Simulator that is gone was shut down.
                Err(Failure::Rpc(e))
                    if (e.code == -32015 || e.code == -32003 && !id.starts_with("sim:"))
                        && unanswered.get_or_insert_with(Instant::now).elapsed()
                            < UNANSWERED_FOR =>
                {
                    continue;
                }
                sensed => sensed?,
            };
            unanswered = None;
            say_unheard(&sensed, &mut unheard, json_out);
            let new = match notifications {
                true => edges.notices(&sensed),
                false => edges
                    .level(&sensed, Instant::now(), one_miss_tells)
                    .into_iter()
                    .collect(),
            };
            for found in new {
                self.fired += 1;
                let firing = Firing {
                    n: self.fired,
                    device: id.clone(),
                    kind,
                    time_ms: match notifications {
                        true => found.posted_ms,
                        false => unix_ms(),
                    },
                    found,
                };
                match json_out {
                    true => print_event(&firing.event()),
                    false => print(&firing.line(sensed.now_ms)),
                }
                let _ = firings.send(firing);
            }
        }
    }
}

/// `watch-phone`: looks until the person stops it, printing a line for each firing and running the program. It ends the
/// same way after an error, which it then returns.
pub async fn run(
    session: &str,
    device: Value,
    args: Args,
    hidden: bool,
    json_out: bool,
) -> Result<String, Failure> {
    let mut asked =
        listen().map_err(|e| Failure::Local(format!("cannot hear Ctrl-C here: {e}")))?;
    let began = Instant::now();
    let mut watched = Watched::default();
    let failed = tokio::select! {
        biased;
        _ = asked.wait_for(|stop| *stop) => None,
        ended = watched.look_on(session, device, args, hidden, json_out) => ended.err(),
    };
    let progress = &watched.progress;
    progress.stopping.store(true, Ordering::SeqCst);
    let waited = Instant::now();
    while progress.running.load(Ordering::SeqCst) != 0 && waited.elapsed() < LAST_RUN_GETS {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    if let Some(id) = &watched.device {
        // A look cut off by the stop may have left half a reply on its connection, so the goodbye takes a new one. The
        // daemon runs it after whatever is queued, whether or not this process is still there to hear.
        let goodbye = async {
            let mut client =
                Client::connect_to_as(&socket::socket_path(), session, "watch").await?;
            look(&mut client, id, &Look::Done).await
        };
        let _ = tokio::time::timeout(GOODBYE_GETS, goodbye).await;
    }
    let fired = watched.fired;
    let running = progress.running.load(Ordering::SeqCst);
    let unrun = fired - progress.started.load(Ordering::SeqCst);
    if json_out {
        let mut stopped =
            json!({"event": "stopped", "fired": fired, "still_running": running, "not_run": unrun});
        return match failed {
            None => Ok(stopped.to_string()),
            Some(failed) => {
                stopped["error"] = json!(failed.message());
                print_event(&stopped);
                Err(failed)
            }
        };
    }
    let mut said = format!(
        "stopped watching after {} s{} · {}",
        began.elapsed().as_secs(),
        if failed.is_some() { " on an error" } else { "" },
        plural(u64::from(fired), "firing")
    );
    if running != 0 {
        said.push_str(&format!(
            " · the program of firing {running} is still running and was left to end by itself"
        ));
    }
    if unrun != 0 {
        said.push_str(&format!(
            " · the program did not run for {}",
            plural(u64::from(unrun), "firing")
        ));
    }
    match failed {
        None => Ok(format!("ok {said}")),
        Some(failed) => {
            if watched.watching {
                print(&said);
            }
            Err(failed)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(key: &str, text: &str, posted_ms: u64) -> Sighting {
        Sighting {
            key: key.into(),
            app: "com.chat".into(),
            app_name: "Chat".into(),
            title: Some("Ada".into()),
            text: Some(text.into()),
            posted_ms,
            ongoing: false,
        }
    }

    fn texts(found: Vec<Sighting>) -> Vec<String> {
        found.into_iter().filter_map(|s| s.text).collect()
    }

    fn listed(seen: &[Sighting]) -> Sensed {
        Sensed {
            now_ms: 100,
            seen: seen.to_vec(),
            ..Sensed::default()
        }
    }

    #[test]
    fn what_is_up_at_the_first_look_never_fires_and_each_new_notification_fires_once() {
        let mut edges = Edges::default();
        let old = notice("a", "old", 90);
        assert!(
            edges
                .notices(&listed(std::slice::from_ref(&old)))
                .is_empty()
        );
        let two = listed(&[notice("c", "second", 103), notice("b", "first", 102), old]);
        assert_eq!(texts(edges.notices(&two)), ["first", "second"]);
        assert!(edges.notices(&two).is_empty());
        assert!(edges.notices(&two).is_empty());
    }

    #[test]
    fn a_post_fires_once_however_often_it_leaves_the_list_and_comes_back() {
        let mut edges = Edges::default();
        edges.notices(&listed(&[]));
        let mut fired = |seen: &[Sighting]| texts(edges.notices(&listed(seen)));
        assert_eq!(fired(&[notice("a", "one", 101)]), ["one"]);
        assert_eq!(fired(&[notice("a", "two", 102)]), ["two"]);
        assert_eq!(fired(&[notice("a", "two", 103)]), ["two"]);
        assert!(fired(&[]).is_empty());
        assert!(fired(&[notice("a", "two", 103)]).is_empty());
        assert!(
            fired(&[notice("v", "from before the watch", 99)]).is_empty(),
            "up when the watch began, and withheld then"
        );
    }

    #[test]
    fn an_ongoing_notification_that_rewrites_itself_fires_once_and_again_when_it_comes_anew() {
        let mut edges = Edges::default();
        edges.notices(&listed(&[]));
        let at = |text: &str, posted_ms| Sighting {
            ongoing: true,
            ..notice("dl", text, posted_ms)
        };
        let withheld = Sensed {
            withheld: vec![Unheard {
                app: "com.chat".into(),
                why: String::new(),
            }],
            ..listed(&[])
        };
        assert_eq!(texts(edges.notices(&listed(&[at("10 %", 101)]))), ["10 %"]);
        assert!(edges.notices(&listed(&[at("20 %", 102)])).is_empty());
        assert!(edges.notices(&withheld).is_empty());
        assert!(edges.notices(&listed(&[at("30 %", 103)])).is_empty());
        assert!(edges.notices(&listed(&[])).is_empty());
        assert_eq!(
            texts(edges.notices(&listed(&[at("again", 104)]))),
            ["again"]
        );
    }

    fn look(there: bool) -> Sensed {
        Sensed {
            seen: there.then(|| notice("", "Done", 0)).into_iter().collect(),
            ..Sensed::default()
        }
    }

    fn fired(edges: &mut Edges, looks: &[bool]) -> Vec<usize> {
        looks
            .iter()
            .enumerate()
            .filter_map(|(i, there)| edges.level(&look(*there), Instant::now(), false).map(|_| i))
            .collect()
    }

    #[test]
    fn a_text_fires_once_each_time_it_appears_and_not_when_it_was_there_at_the_start() {
        let mut edges = Edges::default();
        assert_eq!(fired(&mut edges, &[false, true, true, true]), [1]);
        assert_eq!(fired(&mut edges, &[false, false, true, true]), [2]);
        let mut there = Edges::default();
        assert_eq!(fired(&mut there, &[true, true, false, false, true]), [4]);
    }

    #[test]
    fn one_look_at_another_app_a_second_after_yours_was_last_seen_is_enough_and_a_flicker_is_not() {
        let began = Instant::now();
        let mut edges = Edges::default();
        let mut fires = |there: bool, ms: u64| {
            edges
                .level(&look(there), began + Duration::from_millis(ms), true)
                .is_some()
        };
        assert!(!fires(false, 0));
        assert!(fires(true, 400));
        assert!(!fires(false, 500));
        assert!(!fires(true, 600), "gone for a moment");
        assert!(!fires(false, 2500));
        assert!(fires(true, 2900));
    }

    #[test]
    fn one_look_that_misses_it_does_not_fire_it_again_and_an_unread_look_counts_for_nothing() {
        let mut edges = Edges::default();
        assert_eq!(
            fired(&mut edges, &[false, true, false, true, false, true]),
            [1]
        );
        let unread = Sensed {
            unread: true,
            ..Sensed::default()
        };
        assert!(edges.level(&unread, Instant::now(), false).is_none());
        assert!(edges.level(&unread, Instant::now(), false).is_none());
        assert!(edges.level(&look(true), Instant::now(), false).is_none());
        let mut fresh = Edges::default();
        assert!(fresh.level(&unread, Instant::now(), false).is_none());
        assert!(
            fresh.level(&look(true), Instant::now(), false).is_none(),
            "the first read look is the start"
        );
    }
}
