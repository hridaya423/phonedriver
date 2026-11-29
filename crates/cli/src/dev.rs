//! `phonedriver dev` (decision D235): watch a built app, and after each build install it, go down a saved path to the
//! screen being worked on and say what changed there since the last arrival.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};

use crate::client::{Client, Failure};
use crate::commands::{Globals, Replay, put_display};
use crate::daemon::socket;
use crate::paths;
use phonedriver_core::element::Element;
use phonedriver_core::render::{plural, quote};

const POLL: Duration = Duration::from_millis(100);

/// A build writes its file in pieces; it is finished once its size and time have held this long.
const QUIET: Duration = Duration::from_millis(500);

pub(crate) struct Dev {
    pub artifact: PathBuf,
    pub path: String,
    pub once: bool,
    pub vars: Vec<(String, String)>,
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

/// The next build: the file differs from `installed` and has stopped changing.
async fn built(path: &Path, installed: Option<Stamp>) -> Stamp {
    let mut seen = stamp(path);
    let mut since = Instant::now();
    loop {
        tokio::time::sleep(POLL).await;
        let now = stamp(path);
        if now != seen {
            seen = now;
            since = Instant::now();
            continue;
        }
        if let Some(s) = seen
            && Some(s) != installed
            && since.elapsed() >= QUIET
        {
            return s;
        }
    }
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
    /// The path arrived; what changed on its screen, or the screen's header the first time.
    Arrived(Vec<String>),
    /// The app crashed at step `n` (`None`: as it started), with its exception and first frame in its own code.
    Crashed(Option<usize>, String),
    /// A step failed: what failed, and the screen it met.
    Stopped(String, String),
    /// The system says the app is not responding: at step `n`, its line on the screen.
    NotResponding(Option<usize>, String),
    /// Starting the app failed.
    NotStarted(String),
}

struct Round {
    at: String,
    install: Duration,
    path: Duration,
    end: End,
}

fn secs(d: Duration) -> String {
    format!("{:.1} s", d.as_secs_f64())
}

impl Round {
    fn arrived(&self) -> bool {
        matches!(self.end, End::Arrived(_))
    }

    fn show(&self, name: &str) -> String {
        let indent = |lines: &mut dyn Iterator<Item = &str>| {
            lines
                .map(|l| format!("\n  {l}"))
                .collect::<Vec<_>>()
                .concat()
        };
        let what = match &self.end {
            End::Arrived(changes) if changes.is_empty() => format!(
                "replayed {name} ({}) · no change on the screen",
                secs(self.path)
            ),
            End::Arrived(changes) => format!(
                "replayed {name} ({}){}",
                secs(self.path),
                indent(&mut changes.iter().map(String::as_str))
            ),
            End::Crashed(Some(n), what) => format!("crashed at step {n}: {what}"),
            End::Crashed(None, what) => format!("crashed at start: {what}"),
            End::NotResponding(Some(n), line) => format!("not responding at step {n}: {line}"),
            End::NotResponding(None, line) => format!("not responding: {line}"),
            End::Stopped(head, screen) => {
                format!("{head}\n  screen it met:{}", indent(&mut screen.lines()))
            }
            End::NotStarted(why) => why.clone(),
        };
        format!("{} installed ({}) · {what}", self.at, secs(self.install))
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
            file: &file,
            artifact: &artifact,
            vars: &self.vars,
            seen: seen_file(&device, &app, &name),
        };
        if self.once {
            let round = on.round().await?;
            println!("{}", round.show(&name));
            return Ok(if round.arrived() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            });
        }
        println!(
            "watching {} · path {name} ({})",
            self.artifact.display(),
            plural(steps as u64, "step")
        );
        let mut installed = match stamp(&artifact) {
            Some(now) => {
                println!("{}", on.round().await?.show(&name));
                Some(now)
            }
            None => None,
        };
        loop {
            installed = Some(built(&artifact, installed).await);
            println!("{}", on.round().await?.show(&name));
        }
    }
}

struct Loop<'a> {
    client: &'a mut Client,
    look: &'a mut Client,
    device: &'a Value,
    g: &'a Globals,
    app: &'a str,
    file: &'a Path,
    artifact: &'a Path,
    vars: &'a [(String, String)],
    seen: PathBuf,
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

    async fn round(&mut self) -> Result<Round, Failure> {
        let at = chrono::Local::now().format("%H:%M:%S").to_string();
        let started = Instant::now();
        let install = json!({"action": "install", "path": self.artifact});
        self.client.call("app", self.with(install)).await?;
        let install = started.elapsed();
        let started = Instant::now();
        let end = self.go_down().await?;
        Ok(Round {
            at,
            install,
            path: started.elapsed(),
            end,
        })
    }

    async fn go_down(&mut self) -> Result<End, Failure> {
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
        if !opens {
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
            Ok(_) => Ok(End::Arrived(self.changes().await?)),
            Err(f) if f.exit_code() == 4 => Err(f),
            Err(f) => Ok(ended(f)),
        }
    }

    /// The path's screen against the last arrival, as the diff of `dev`'s own session sees it. A change too large
    /// for that diff (it answers with the whole screen) is told element by element.
    async fn changes(&mut self) -> Result<Vec<String>, Failure> {
        let mut asked = self.with(json!({"diff": true, "elements": true}));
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
        Ok(match (r["kind"].as_str(), before) {
            (Some("diff"), before) => {
                let before: BTreeMap<String, String> =
                    before.unwrap_or_default().into_iter().collect();
                text.lines()
                    .filter(|l| !l.trim().is_empty())
                    .flat_map(|l| read_out(l, &before))
                    .collect()
            }
            (_, Some(before)) => compared(&before, &now),
            (_, None) => {
                let skip = crate::wire::device_line_at(text);
                text.lines()
                    .enumerate()
                    .find(|(i, _)| Some(*i) != skip)
                    .map(|(_, l)| vec![l.to_string()])
                    .unwrap_or_default()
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
