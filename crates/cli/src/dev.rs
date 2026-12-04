//! `phonedriver dev` (decision D235): watch a built app, and after each build install it, go down a saved path to the
//! screen being worked on and say what changed there since the last arrival.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};

use crate::client::{Client, Failure};
use crate::commands::{Globals, Replay, put_display};
use crate::daemon::socket;
use crate::paths;
use phonedriver_core::element::Element;
use phonedriver_core::render::{json_safe, plural, quote};

const POLL: Duration = Duration::from_millis(100);

/// Listing the source folder runs git, so it is read less often than one file.
const SOURCES_POLL: Duration = Duration::from_millis(300);

/// How many of a failed build's last lines are printed.
const BUILD_LINES: usize = 12;

/// A build writes its file in pieces; it is finished once its size and time have held this long.
const QUIET: Duration = Duration::from_millis(500);

/// How many rounds in a row `dev -- <build>` starts from files that changed while a round ran before it waits for a
/// save (decision D311): one for a save made during a build, one to learn a file the build writes, one spare.
const ROUNDS_IN_A_ROW: usize = 3;

pub(crate) struct Dev {
    pub artifact: PathBuf,
    pub path: String,
    pub once: bool,
    pub vars: Vec<(String, String)>,
    /// The build command given after `--`; with it the source folder is watched instead of the artifact.
    pub build: Vec<String>,
}

/// The size, newest time and count of a file, or of every file in a folder (an iOS `.app`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    bytes: u64,
    newest: Option<SystemTime>,
    files: u64,
}

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_dir() {
        return Some(Stamp {
            bytes: meta.len(),
            newest: meta.modified().ok(),
            files: 1,
        });
    }
    let mut all = Stamp {
        bytes: 0,
        newest: None,
        files: 0,
    };
    let mut folders = vec![path.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).ok()?.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                folders.push(entry.path());
                continue;
            }
            all.bytes += meta.len();
            all.files += 1;
            all.newest = all.newest.max(meta.modified().ok());
        }
    }
    Some(all)
}

/// What `read` gives once it differs from `last` and has stopped changing for `QUIET`.
async fn settled<T: PartialEq>(
    poll: Duration,
    last: Option<&T>,
    read: impl Fn() -> Option<T>,
) -> T {
    let mut seen = read();
    let mut since = Instant::now();
    loop {
        tokio::time::sleep(poll).await;
        let now = read();
        if now != seen {
            seen = now;
            since = Instant::now();
            continue;
        }
        if seen.as_ref() != last
            && since.elapsed() >= QUIET
            && let Some(settled) = seen.take()
        {
            return settled;
        }
    }
}

/// Files by their path in the folder, with their stamps.
type Sources = BTreeMap<String, Option<Stamp>>;

/// How a session lists the folder: by git when the folder is in a work tree and git runs when the session starts,
/// else by walking it. A listing that fails later is no listing, not a change of how to list.
#[derive(Clone, Copy)]
enum Lister {
    Git,
    Walk,
}

impl Lister {
    fn of(folder: &Path) -> Lister {
        match git_listed(folder) {
            Ok(_) => Lister::Git,
            Err(_) => Lister::Walk,
        }
    }
}

fn sources(folder: &Path, by: Lister) -> Result<Sources, String> {
    match by {
        Lister::Git => git_listed(folder),
        Lister::Walk => walked(folder),
    }
}

/// Every file git lists in `folder`, tracked or not, with what `.gitignore` leaves out left out, and its stamp.
fn git_listed(folder: &Path) -> Result<Sources, String> {
    let out = std::process::Command::new("git")
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .current_dir(folder)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(out
        .stdout
        .split(|b| *b == 0)
        .filter(|f| !f.is_empty())
        .map(|f| {
            let name = String::from_utf8_lossy(f).to_string();
            let at = stamp(&folder.join(&name));
            (name, at)
        })
        .collect())
}

const WALK_LIMIT: usize = 20_000;

const NOT_SOURCES: &[&str] = &["target", "node_modules", "build", "DerivedData", "dist"];

/// The files under `folder` in name order, up to `WALK_LIMIT`, leaving out hidden entries and build output.
fn walked(folder: &Path) -> Result<Sources, String> {
    let mut found = Sources::new();
    let mut folders = vec![PathBuf::new()];
    let mut visited_dirs: usize = 0;
    while let Some(sub) = folders.pop() {
        visited_dirs += 1;
        if visited_dirs > WALK_LIMIT {
            return Ok(found);
        }
        let at = folder.join(&sub);
        let read = match std::fs::read_dir(&at) {
            Ok(r) => r,
            Err(e)
                if !sub.as_os_str().is_empty()
                    && matches!(
                        e.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
                    ) =>
            {
                continue;
            }
            Err(e) => return Err(format!("cannot list {}: {e}", at.display())),
        };
        let mut entries = read.filter_map(Result::ok).collect::<Vec<_>>();
        entries.sort_by_key(|e| std::cmp::Reverse(e.file_name()));
        for entry in entries {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.starts_with('.') {
                continue;
            }
            let path = sub.join(name);
            match entry.file_type() {
                Ok(t) if t.is_dir() => {
                    if !NOT_SOURCES.contains(&name) {
                        folders.push(path);
                    }
                }
                Ok(t) if t.is_file() => {
                    if found.len() == WALK_LIMIT {
                        return Ok(found);
                    }
                    let key = path
                        .components()
                        .map(|c| c.as_os_str().to_string_lossy())
                        .collect::<Vec<_>>()
                        .join("/");
                    found.insert(key, stamp(&folder.join(&path)));
                }
                _ => {}
            }
        }
    }
    Ok(found)
}

/// Up to five of `files`, and how many more.
fn some(files: &BTreeSet<String>) -> String {
    let shown = files.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
    match files.len() {
        0..=5 => shown,
        n => format!("{shown} and {} more", n - 5),
    }
}

/// The files whose stamp differs between two listings, including those that came or went.
fn changed(before: &Sources, after: &Sources) -> BTreeSet<String> {
    let differ = |a: &Sources, b: &Sources| {
        a.iter()
            .filter(|(f, s)| b.get(*f) != Some(*s))
            .map(|(f, _)| f.clone())
            .collect::<Vec<_>>()
    };
    differ(before, after)
        .into_iter()
        .chain(differ(after, before))
        .collect()
}

/// Runs the build command in `folder`; when it fails, its exit code and last lines.
async fn build(command: &[String], folder: &Path) -> Result<(), (Option<i32>, Vec<String>)> {
    use tokio::io::AsyncBufReadExt;
    let mut child = tokio::process::Command::new(&command[0])
        .args(&command[1..])
        .current_dir(folder)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| (None, vec![format!("cannot run {}: {e}", command[0])]))?;
    let tail = std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
    let keep = |stream: Option<Box<dyn tokio::io::AsyncRead + Unpin + Send>>| {
        let tail = tail.clone();
        tokio::spawn(async move {
            let Some(stream) = stream else { return };
            let mut lines = tokio::io::BufReader::new(stream).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let mut tail = tail.lock().unwrap_or_else(|p| p.into_inner());
                if !line.trim().is_empty() {
                    tail.push_back(line.trim_end().to_string());
                }
                if tail.len() > BUILD_LINES {
                    tail.pop_front();
                }
            }
        })
    };
    keep(child.stdout.take().map(|s| Box::new(s) as _));
    keep(child.stderr.take().map(|s| Box::new(s) as _));
    // Gradle leaves a daemon running that holds the build's output open (seen on win-pc: the ssh session that ran
    // `gradlew.bat` never ended), so the build is over when its own process exits, not when its output closes.
    let status = child
        .wait()
        .await
        .map_err(|e| (None, vec![format!("{} did not finish: {e}", command[0])]))?;
    tokio::time::sleep(Duration::from_millis(50)).await;
    if status.success() {
        return Ok(());
    }
    let lines = tail
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .cloned()
        .collect();
    Err((status.code(), lines))
}

/// The app and steps file of the path `asked`: `<app id>/<name>`, or a name only one app has a path of.
fn path_file(folder: &Path, asked: &str) -> Result<(String, PathBuf), String> {
    if let Some((app, name)) = asked.split_once('/') {
        return paths::file(folder, app, app, name).map(|f| (app.to_string(), f));
    }
    let mut apps: Vec<String> = std::fs::read_dir(folder.join(paths::DIR))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .collect();
    apps.sort();
    let mut found: Vec<(String, PathBuf)> = apps
        .into_iter()
        .filter_map(|app| {
            paths::file(folder, &app, &app, asked)
                .ok()
                .map(|f| (app, f))
        })
        .collect();
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err(match paths::known(folder) {
            Some(_) => format!(
                "no app has a path {asked} in {}; `launch <app>` lists an app's paths",
                folder.join(paths::DIR).display()
            ),
            None => format!(
                "no app has a path {asked}: a run saved as {}/<app id>/{asked}.steps is one",
                paths::DIR
            ),
        }),
        _ => {
            let named: Vec<String> = found.iter().map(|(a, _)| format!("{a}/{asked}")).collect();
            Err(format!(
                "{} apps have a path {asked}; give --path one of {}",
                found.len(),
                named.join(", ")
            ))
        }
    }
}

/// How a round ended.
enum End {
    /// The path arrived; what changed on its screen, or (`first`) the screen's header.
    Arrived { first: bool, lines: Vec<String> },
    /// The app crashed at step `n` (`None`: as it started), with its exception and first frame in its own code.
    Crashed(Option<usize>, String),
    /// A step failed: what failed, and the screen it met.
    Stopped(String, String),
    /// The system says the app is not responding: at step `n`, its line on the screen.
    NotResponding(Option<usize>, String),
    /// Starting the app, or putting its checkpoint back, failed.
    NotStarted(String),
    /// The build command failed: its exit code and last lines. Nothing was installed.
    BuildFailed(Option<i32>, Vec<String>),
}

struct Round {
    at: String,
    built: Option<Duration>,
    install: Option<Duration>,
    /// The checkpoint put back after the install, and how long that took.
    rewound: Option<(String, Duration)>,
    path: Duration,
    end: End,
}

fn secs(d: Duration) -> String {
    format!("{:.1} s", d.as_secs_f64())
}

impl Round {
    fn arrived(&self) -> bool {
        matches!(self.end, End::Arrived { .. })
    }

    fn show(&self, name: &str) -> String {
        let indent = |lines: &mut dyn Iterator<Item = &str>| {
            lines
                .map(|l| format!("\n  {l}"))
                .collect::<Vec<_>>()
                .concat()
        };
        let mut done = vec![self.at.clone()];
        if let End::BuildFailed(code, lines) = &self.end {
            let exit = code.map_or_else(String::new, |c| format!("exit {c}, "));
            let took = self.built.map(secs).unwrap_or_default();
            return format!(
                "{} build failed ({exit}{took}){}",
                self.at,
                indent(&mut lines.iter().map(String::as_str))
            );
        }
        if let Some(built) = self.built {
            done.push(format!("built ({})", secs(built)));
        }
        if let Some(install) = self.install {
            done.push(format!("installed ({})", secs(install)));
        }
        let mut done = vec![done.join(" ")];
        if let Some((checkpoint, took)) = &self.rewound {
            done.push(format!("rewound to {checkpoint:?} ({})", secs(*took)));
        }
        done.push(match &self.end {
            End::Arrived { lines, .. } if lines.is_empty() => format!(
                "replayed {name} ({}) · no change on the screen",
                secs(self.path)
            ),
            End::Arrived { lines, .. } => format!(
                "replayed {name} ({}){}",
                secs(self.path),
                indent(&mut lines.iter().map(String::as_str))
            ),
            End::Crashed(Some(n), what) => format!("crashed at step {n}: {what}"),
            End::Crashed(None, what) => format!("crashed at start: {what}"),
            End::NotResponding(Some(n), line) => format!("not responding at step {n}: {line}"),
            End::NotResponding(None, line) => format!("not responding: {line}"),
            End::Stopped(head, screen) => {
                format!("{head}\n  screen it met:{}", indent(&mut screen.lines()))
            }
            End::NotStarted(why) => why.clone(),
            End::BuildFailed(..) => unreachable!("returned above"),
        });
        done.join(" · ")
    }

    /// The same facts as data (`--json`), one object a round.
    fn json(&self, name: &str) -> Value {
        let ms = |d: Duration| d.as_millis() as u64;
        let mut v = json!({"at": self.at, "path": name, "arrived": self.arrived()});
        if let Some(d) = self.built {
            v["built_ms"] = json!(ms(d));
        }
        if let Some(d) = self.install {
            v["installed_ms"] = json!(ms(d));
            v["path_ms"] = json!(ms(self.path));
        }
        if let Some((checkpoint, d)) = &self.rewound {
            v["rewound"] = json!({"checkpoint": checkpoint, "ms": ms(*d)});
        }
        match &self.end {
            End::Arrived { first: true, lines } => v["screen"] = json!(lines.first()),
            End::Arrived { lines, .. } => v["changes"] = json!(lines),
            End::Crashed(step, what) => v["crashed"] = json!({"step": step, "what": what}),
            End::NotResponding(step, line) => {
                v["not_responding"] = json!({"step": step, "line": line});
            }
            End::Stopped(error, screen) => v["stopped"] = json!({"error": error, "screen": screen}),
            End::NotStarted(error) => v["error"] = json!(error),
            End::BuildFailed(code, lines) => {
                v["build_failed"] = json!({"exit": code, "lines": lines});
            }
        }
        v
    }
}

/// `@e12 ` taken out of a line: the refs are those of `dev`'s own look at the screen, which no other call knows.
fn without_refs(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find("@e") {
        let digits = rest[at + 2..]
            .chars()
            .take_while(char::is_ascii_digit)
            .count();
        if digits == 0 {
            out.push_str(&rest[..at + 2]);
            rest = &rest[at + 2..];
            continue;
        }
        out.push_str(&rest[..at]);
        let end = at + 2 + digits;
        rest = rest[end..].strip_prefix(' ').unwrap_or(&rest[end..]);
    }
    out.push_str(rest);
    out
}

/// A diff line in the reader's words: a removal names each element as it was, from `before`.
fn read_out(line: &str, before: &BTreeMap<String, String>) -> Vec<String> {
    match line.strip_prefix("- ") {
        Some(refs) if refs.split(' ').all(|r| r.starts_with("@e")) => refs
            .split(' ')
            .map(|r| {
                let r = r.trim_start_matches('@');
                format!("- {}", before.get(r).map_or(r, String::as_str))
            })
            .collect(),
        _ => vec![without_refs(line)],
    }
}

fn named(e: &Element) -> String {
    match &e.label {
        Some(label) => format!("{} {}", e.role.name(), quote(label)),
        None => e.role.name().to_string(),
    }
}

/// What `dev` last saw on the path's screen, kept in the home so a later `--once` says what was removed.
fn seen_file(device: &Value, app: &str, name: &str) -> PathBuf {
    let key: String = format!("{}-{app}-{name}", device.as_str().unwrap_or_default())
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    socket::home().join("dev").join(format!("{key}.json"))
}

impl Dev {
    pub async fn run(self, session: &str, g: &Globals) -> ExitCode {
        match self.watch(session, g).await {
            Ok(code) => code,
            Err(f) => {
                eprintln!("error: {}", f.message());
                if let Some(h) = f.hint() {
                    eprintln!("hint: {h}");
                }
                ExitCode::from(f.exit_code())
            }
        }
    }

    async fn watch(&self, session: &str, g: &Globals) -> Result<ExitCode, Failure> {
        let folder = g.folder.clone().unwrap_or_else(|| PathBuf::from("."));
        let (app, file) = path_file(&folder, &self.path).map_err(Failure::Local)?;
        let name = paths::named(&file).map_or_else(|| self.path.clone(), |(_, n)| n);
        let steps = Replay::read(&file, 1, self.vars.clone())?.steps;
        let steps = steps.len() + 1 - first_step(&steps);
        let artifact = std::path::absolute(&self.artifact).map_err(|e| {
            Failure::Local(format!("cannot resolve {}: {e}", self.artifact.display()))
        })?;
        let by = match self.build.is_empty() {
            true => Lister::Walk,
            false => Lister::of(&folder),
        };
        let baseline = match self.build.is_empty() {
            true => None,
            false => Some(sources(&folder, by).map_err(|why| {
                Failure::Local(format!(
                    "with a build command, dev watches the files in this folder: {why}"
                ))
            })?),
        };
        let mut client = Client::connect(session.to_string()).await?;
        let mut asked = json!({});
        if let Some(d) = &g.device {
            asked["device"] = json!(d);
        }
        let device = client.call("device", asked).await?["device"].take();
        let mut look = Client::connect(format!("{session}.dev.{app}.{name}")).await?;
        let mut on = Loop {
            client: &mut client,
            look: &mut look,
            device: &device,
            g,
            app: &app,
            name: &name,
            file: &file,
            artifact: &artifact,
            vars: &self.vars,
            seen: seen_file(&device, &app, &name),
            first: !self.once,
        };
        let say = |round: &Round| match g.json {
            true => println!("{}", json_safe(&round.json(&name).to_string())),
            false => println!("{}", round.show(&name)),
        };
        if self.once {
            let round = match self.build.is_empty() {
                true => on.round(None).await?,
                false => on.built(&self.build, &folder, None).await?.0,
            };
            say(&round);
            return Ok(if round.arrived() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            });
        }
        match g.json {
            true => println!(
                "{}",
                json!({"watching": self.artifact, "path": name, "steps": steps, "build": self.build})
            ),
            false => println!(
                "watching {} · path {name} ({})",
                match &baseline {
                    Some(_) => format!("this folder, building with `{}`", self.build.join(" ")),
                    None if !artifact.exists() =>
                        format!("{}, which does not exist yet", self.artifact.display()),
                    None => self.artifact.display().to_string(),
                },
                plural(steps as u64, "step")
            ),
        }
        if let Some(mut before) = baseline {
            // The artifact is what the build is for: its own change during a build is not a person's save.
            // Decision D311: a file saved while a round runs starts one more round when it ends. A file that changed
            // during the build in two rounds running, and at no other time, is the build's own and no longer starts
            // one; a change to it while no build runs is a person's again. A listing that fails keeps the last good
            // one: an empty one would make every file look changed.
            let mut own = BTreeSet::new();
            if let Ok(inside) =
                artifact.strip_prefix(std::path::absolute(&folder).unwrap_or_default())
            {
                own.insert(inside.to_string_lossy().replace('\\', "/"));
            }
            let (mut wrote, mut in_a_row) = (BTreeSet::new(), 0);
            loop {
                let (round, built) = on.built(&self.build, &folder, Some(by)).await?;
                let built = built.unwrap_or_else(|| before.clone());
                // Observed on Windows under load (2026-11-30, 3 of 11 runs): with the round printed first, a file
                // saved on seeing it was read into the listing after the round and never built.
                let ended = sources(&folder, by).unwrap_or_else(|_| built.clone());
                say(&round);
                let during = changed(&before, &built);
                let since = changed(&built, &ended);
                own.retain(|f| !since.contains(f));
                for f in during.intersection(&wrote) {
                    if !since.contains(f) && own.insert(f.clone()) {
                        match g.json {
                            true => println!("{}", json!({"build_writes": f, "watched": false})),
                            false => println!("build writes {f}: not watched"),
                        }
                    }
                }
                let starting: BTreeSet<String> = since
                    .iter()
                    .chain(during.difference(&own))
                    .cloned()
                    .collect();
                wrote = during;
                before = ended;
                if !starting.is_empty() {
                    if in_a_row < ROUNDS_IN_A_ROW {
                        in_a_row += 1;
                        continue;
                    }
                    match g.json {
                        true => println!(
                            "{}",
                            json!({"rounds_keep_starting": starting, "waiting_for_save": true})
                        ),
                        false => println!(
                            "rounds keep starting from files changed while they ran ({}): waiting for a save; \
                             .gitignore stops them",
                            some(&starting)
                        ),
                    }
                }
                in_a_row = 0;
                let now = settled(SOURCES_POLL, Some(&before), || sources(&folder, by).ok()).await;
                let edited = changed(&before, &now);
                own.retain(|f| !edited.contains(f));
                before = now;
            }
        }
        let mut installed = match stamp(&artifact) {
            Some(now) => {
                say(&on.round(None).await?);
                Some(now)
            }
            None => None,
        };
        loop {
            installed = Some(settled(POLL, installed.as_ref(), || stamp(&artifact)).await);
            say(&on.round(None).await?);
        }
    }
}

struct Loop<'a> {
    client: &'a mut Client,
    look: &'a mut Client,
    device: &'a Value,
    g: &'a Globals,
    app: &'a str,
    name: &'a str,
    file: &'a Path,
    artifact: &'a Path,
    vars: &'a [(String, String)],
    seen: PathBuf,
    /// The next arrival prints the screen's header, as the first of a watch does.
    first: bool,
}

impl Loop<'_> {
    fn with(&self, mut params: Value) -> Value {
        params["device"] = self.device.clone();
        if self.g.share {
            params["share"] = json!(true);
        }
        put_display(&mut params, self.g.display);
        params
    }

    /// Builds, and when the build works, goes on as `round` does; with `list`, also the folder's listing as the
    /// build left it, made that way.
    async fn built(
        &mut self,
        command: &[String],
        folder: &Path,
        list: Option<Lister>,
    ) -> Result<(Round, Option<Sources>), Failure> {
        let at = chrono::Local::now().format("%H:%M:%S").to_string();
        let started = Instant::now();
        let built = build(command, folder).await;
        let took = started.elapsed();
        let listed = list.and_then(|by| sources(folder, by).ok());
        let round = match built {
            Ok(()) => self.round(Some(took)).await?,
            Err((code, lines)) => Round {
                at,
                built: Some(took),
                install: None,
                rewound: None,
                path: Duration::ZERO,
                end: End::BuildFailed(code, lines),
            },
        };
        Ok((round, listed))
    }

    async fn round(&mut self, built: Option<Duration>) -> Result<Round, Failure> {
        let at = chrono::Local::now().format("%H:%M:%S").to_string();
        let started = Instant::now();
        let install = json!({"action": "install", "path": self.artifact});
        self.client.call("app", self.with(install)).await?;
        let install = started.elapsed();
        let started = Instant::now();
        let rewound = match self.rewind().await? {
            Ok(rewound) => rewound.map(|r| (r, started.elapsed())),
            Err(why) => {
                return Ok(Round {
                    at,
                    built,
                    install: Some(install),
                    rewound: None,
                    path: Duration::ZERO,
                    end: End::NotStarted(why),
                });
            }
        };
        let started = Instant::now();
        let end = self.go_down(rewound.is_some()).await?;
        Ok(Round {
            at,
            built,
            install: Some(install),
            rewound,
            path: started.elapsed(),
            end,
        })
    }

    /// Puts back the app's checkpoint named as the path (decision D160), which also starts the app. A checkpoint
    /// of the whole device is left alone: it holds the build from before.
    async fn rewind(&mut self) -> Result<Result<Option<String>, String>, Failure> {
        let list = self
            .client
            .call("checkpoint", self.with(json!({"action": "list"})))
            .await?;
        let ours = list["checkpoints"].as_array().is_some_and(|all| {
            all.iter()
                .any(|c| c["name"] == self.name && c["kind"] == "app")
        });
        if !ours {
            return Ok(Ok(None));
        }
        let asked = self.with(json!({"action": "rewind", "name": self.name}));
        match self.client.call("checkpoint", asked).await {
            Ok(_) => Ok(Ok(Some(self.name.to_string()))),
            Err(f) if f.exit_code() == 4 => Err(f),
            Err(f) => Ok(Err(format!(
                "putting back the checkpoint {:?} failed: {}",
                self.name,
                f.message()
            ))),
        }
    }

    async fn go_down(&mut self, started: bool) -> Result<End, Failure> {
        let (g, device) = (self.g, self.device);
        let with = |mut params: Value| {
            params["device"] = device.clone();
            if g.share {
                params["share"] = json!(true);
            }
            put_display(&mut params, g.display);
            params
        };
        let act = |action: Value| {
            let mut p = json!({"action": action, "settle": !g.no_settle});
            if !g.ask.is_empty() {
                p["ask"] = json!(g.ask);
            }
            if let Some(t) = g.timeout {
                p["timeout_ms"] = json!(t);
            }
            with(p)
        };
        let mut replay = Replay::read(self.file, 1, self.vars.to_vec())?;
        replay.from = first_step(&replay.steps);
        replay.any_build = true;
        replay.stop_at_crash = true;
        let opens = replay
            .steps
            .get(replay.from - 1)
            .is_some_and(|s| s["method"] == "act" && s["params"]["action"]["kind"] == "launch");
        if opens && started {
            replay.from += 1;
        }
        if !opens && !started {
            let start = json!({"kind": "launch", "app": self.app, "restart": true});
            match self.client.call("act", act(start)).await {
                Ok(r) => {
                    if let Some(what) = r["crashed"]["what"].as_str() {
                        return Ok(End::Crashed(None, what.to_string()));
                    }
                }
                Err(f) if f.exit_code() == 4 => return Err(f),
                Err(f) => return Ok(End::NotStarted(f.message())),
            }
        }
        match replay.play(self.client, &act, &with, true).await {
            Ok(_) => {
                let (first, lines) = self.changes().await?;
                Ok(End::Arrived { first, lines })
            }
            Err(f) if f.exit_code() == 4 => Err(f),
            Err(f) => Ok(ended(f)),
        }
    }

    /// The path's screen against the last arrival, as the diff of `dev`'s own session sees it. A change too large
    /// for that diff (it answers with the whole screen) is told element by element.
    async fn changes(&mut self) -> Result<(bool, Vec<String>), Failure> {
        let first = std::mem::take(&mut self.first);
        let mut asked = self.with(json!({"diff": !first, "elements": true}));
        asked["share"] = json!(true);
        let r = self.look.call("snapshot", asked).await?;
        let now: Seen = serde_json::from_value::<Vec<Element>>(r["elements"].clone())
            .unwrap_or_default()
            .iter()
            .filter(|e| e.label.is_some() || e.value.is_some())
            .map(|e| (e.r#ref.to_string(), line(e)))
            .collect();
        let before: Option<Seen> = std::fs::read(&self.seen)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
        if let Some(folder) = self.seen.parent() {
            let _ = std::fs::create_dir_all(folder)
                .and_then(|()| std::fs::write(&self.seen, json!(now).to_string()));
        }
        let text = r["text"].as_str().unwrap_or_default();
        let before = before.filter(|_| !first);
        Ok(match (r["kind"].as_str(), before) {
            (Some("diff"), before) => {
                let before: BTreeMap<String, String> =
                    before.unwrap_or_default().into_iter().collect();
                let lines = text
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .flat_map(|l| read_out(l, &before))
                    .collect();
                (false, lines)
            }
            (_, Some(before)) => (false, compared(&before, &now)),
            (_, None) => {
                let skip = crate::wire::device_line_at(text);
                let header = text
                    .lines()
                    .enumerate()
                    .find(|(i, _)| Some(*i) != skip)
                    .map(|(_, l)| vec![l.to_string()])
                    .unwrap_or_default();
                (true, header)
            }
        })
    }
}

/// Each labelled element of a screen by its ref, in screen order, as `line` writes it.
type Seen = Vec<(String, String)>;

/// An element as a diff line names it: role, label, value and state, with no ref.
fn line(e: &Element) -> String {
    let mut out = named(e);
    if let Some(value) = phonedriver_core::render::shown_value(e) {
        out.push(' ');
        out.push_str(&quote(&value));
    }
    for word in phonedriver_core::render::state_words(e) {
        out.push(' ');
        out.push_str(word);
    }
    out
}

/// Two screens element by element: `-` for one no longer there, `~` for one that changed, `+` for a new one.
fn compared(before: &Seen, now: &Seen) -> Vec<String> {
    let was: BTreeMap<&str, &str> = before
        .iter()
        .map(|(r, l)| (r.as_str(), l.as_str()))
        .collect();
    let is: BTreeMap<&str, &str> = now.iter().map(|(r, l)| (r.as_str(), l.as_str())).collect();
    let gone = before
        .iter()
        .filter(|(r, _)| !is.contains_key(r.as_str()))
        .map(|(_, l)| format!("- {l}"));
    let came = now.iter().filter_map(|(r, l)| match was.get(r.as_str()) {
        None => Some(format!("+ {l}")),
        Some(old) if old != l => Some(format!("~ {old} → {l}")),
        Some(_) => None,
    });
    gone.chain(came).collect()
}

/// The first step `dev` runs, counted from 1: after the installs a path saved after `apps install` begins with,
/// since `dev` installs each build itself.
fn first_step(steps: &[Value]) -> usize {
    1 + steps
        .iter()
        .take_while(|s| s["method"] == "app" && s["params"]["action"] == "install")
        .count()
}

/// How a replay that stopped ended: a crash, the system's not-responding dialog, or a step that failed.
fn ended(f: Failure) -> End {
    let Failure::Rpc(e) = &f else {
        return End::Stopped(f.message(), String::new());
    };
    let step = e.data["step"].as_u64().map(|n| n as usize);
    if let Some(what) = e.data["crashed"].as_str() {
        return End::Crashed(step, what.to_string());
    }
    if let Some(what) = e.data["not_responding"].as_str() {
        return End::NotResponding(step, what.to_string());
    }
    let (head, screen) = e
        .message
        .split_once("\nscreen now:\n")
        .unwrap_or((&e.message, ""));
    let head = head.lines().next().unwrap_or_default().to_string();
    match screen.lines().find(|l| l.contains("isn't responding")) {
        Some(line) => End::NotResponding(step, line.trim().to_string()),
        None => End::Stopped(head, screen.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outside_git_the_sources_are_the_files_a_walk_finds_without_hidden_or_build_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for f in [
            "pubspec.yaml",
            "lib/main.dart",
            "lib/screens/home.dart",
            ".env",
            ".git/HEAD",
            ".dart_tool/cache",
            ".gradle/x",
            ".next/x",
            "build/app.apk",
            "target/debug/x",
            "node_modules/a/index.js",
            "ios/DerivedData/x",
            "dist/x",
        ] {
            let path = root.join(f);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, f).unwrap();
        }
        let listed = sources(root, Lister::of(root)).unwrap();
        assert_eq!(
            listed.keys().map(String::as_str).collect::<Vec<_>>(),
            ["lib/main.dart", "lib/screens/home.dart", "pubspec.yaml"]
        );
        assert!(listed.values().all(Option::is_some));
        std::fs::write(
            root.join("lib/main.dart"),
            "changed, and longer than before",
        )
        .unwrap();
        assert_eq!(
            changed(&listed, &sources(root, Lister::Walk).unwrap()),
            BTreeSet::from(["lib/main.dart".to_string()])
        );
    }

    #[test]
    fn a_diff_line_loses_its_refs_and_a_removal_names_what_was_there() {
        let before: BTreeMap<String, String> = [
            ("e3".to_string(), "button \"Pay now\"".to_string()),
            ("e4".to_string(), "text \"Total\"".to_string()),
        ]
        .into();
        assert_eq!(
            read_out("~ @e5 button \"Pay now\" → \"Place order\"", &before),
            ["~ button \"Pay now\" → \"Place order\""]
        );
        assert_eq!(
            read_out("+ @e7 text \"Free delivery over $30\"", &before),
            ["+ text \"Free delivery over $30\""]
        );
        assert_eq!(
            read_out("- @e3 @e4", &before),
            ["- button \"Pay now\"", "- text \"Total\""]
        );
        assert_eq!(read_out("keyboard hidden", &before), ["keyboard hidden"]);
        assert_eq!(without_refs("mail me@example.com"), "mail me@example.com");
    }

    #[test]
    fn an_element_is_named_as_the_screen_shows_it() {
        let switch = Element {
            r#ref: phonedriver_core::element::Ref(45),
            role: phonedriver_core::element::Role::Switch,
            label: Some("Dark theme".into()),
            value: Some("OFF".into()),
            hint: None,
            id: None,
            bounds: phonedriver_core::geometry::Rect {
                x: 0.0,
                y: 0.0,
                w: 10.0,
                h: 10.0,
            },
            state: phonedriver_core::element::ElementState::CHECKABLE
                | phonedriver_core::element::ElementState::ENABLED,
            actions: Default::default(),
            position: None,
            collection: None,
            source: phonedriver_core::element::Source::Tree,
            children: Vec::new(),
        };
        assert_eq!(line(&switch), "switch \"Dark theme\" off");
    }

    #[test]
    fn a_new_screen_is_told_element_by_element() {
        let seen = |pairs: &[(&str, &str)]| -> Seen {
            pairs
                .iter()
                .map(|(r, l)| (r.to_string(), l.to_string()))
                .collect()
        };
        let before = seen(&[
            ("e1", "heading \"Checkout\""),
            ("e2", "button \"Pay now\""),
            ("e3", "switch \"Gift\" off"),
        ]);
        let now = seen(&[
            ("e1", "heading \"Checkout\""),
            ("e3", "switch \"Gift\" on"),
            ("e4", "button \"Place order\""),
        ]);
        assert_eq!(
            compared(&before, &now),
            [
                "- button \"Pay now\"",
                "~ switch \"Gift\" off → switch \"Gift\" on",
                "+ button \"Place order\""
            ]
        );
    }

    #[test]
    fn a_folder_changes_its_stamp_when_a_file_inside_it_changes() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Shop.app");
        std::fs::create_dir_all(app.join("Frameworks")).unwrap();
        std::fs::write(app.join("Shop"), b"one").unwrap();
        let first = stamp(&app).unwrap();
        std::fs::write(app.join("Frameworks/Lib"), b"two").unwrap();
        let second = stamp(&app).unwrap();
        assert_ne!(first, second);
        assert_eq!(second.files, 2);
        assert_eq!(stamp(&dir.path().join("gone.apk")), None);
    }
}
