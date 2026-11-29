//! `phonedriver start`: from nothing to a phone that answers, or to the one thing the person must do (D232).
//!
//! It is the existing commands in order: the device list, `boot`, `doctor`'s checks and its adb offer, `init`'s
//! agents, then one snapshot. Nothing that downloads, pairs, signs or changes a setting happens unasked (D233).

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::client::{Client, Failure};
use crate::doctor::{Check, Status};
use crate::init::Outcome;
use crate::wire::{DeviceEntry, Observation, VERSION};

const WIDTH: usize = 80;

/// Where `start` reads answers and writes its lines. `interactive` is a person at a terminal; without one nothing
/// is asked. `yes` answers the questions D233 lists as safe.
pub struct Terminal<'a> {
    pub out: &'a mut dyn Write,
    pub input: &'a mut dyn BufRead,
    pub interactive: bool,
    pub yes: bool,
}

/// What `start` runs on this machine besides the daemon: `doctor`'s and `init`'s own code.
#[async_trait]
pub trait Machine {
    /// `doctor`'s checks of the adb server and Xcode.
    async fn tools(&self) -> Vec<Check>;
    /// Google's Platform-Tools offer, when no adb is installed and Google publishes one for this machine.
    async fn adb_offer(&self) -> Option<String>;
    /// Downloads Platform-Tools; the installed adb's path.
    async fn install_adb(&self) -> Result<String, String>;
    /// `doctor`'s checks of one device.
    async fn probe(&self, id: &str) -> Vec<Check>;
    /// `init`'s agents: each agent's name and what became of it.
    fn agents(&self) -> Vec<(&'static str, Outcome)>;
}

/// This machine.
pub struct Here {
    pub home: PathBuf,
}

#[async_trait]
impl Machine for Here {
    async fn tools(&self) -> Vec<Check> {
        crate::doctor::tools(&self.home).await
    }

    async fn adb_offer(&self) -> Option<String> {
        #[cfg(feature = "android")]
        if let crate::doctor::AdbNeed::Missing(offer) = crate::doctor::adb_need(&self.home).await {
            return offer;
        }
        None
    }

    async fn install_adb(&self) -> Result<String, String> {
        #[cfg(feature = "android")]
        return phonedriver_android::platform_tools::download(&self.home)
            .await
            .map(|p| p.display().to_string())
            .map_err(|e| e.to_string());
        #[cfg(not(feature = "android"))]
        Err("this build has no Android support".into())
    }

    async fn probe(&self, id: &str) -> Vec<Check> {
        crate::doctor::checks(&self.home, Some(id), false).await
    }

    fn agents(&self) -> Vec<(&'static str, Outcome)> {
        crate::init::agents(&crate::init::Server::here(), false)
            .into_iter()
            .map(|(name, outcome, _)| (name, outcome))
            .collect()
    }
}

/// A person's answer, or that no one could give one.
enum Answer {
    Yes,
    No,
    NoTerminal,
}

/// Exit codes as the other commands use them: 3 a person must act, 4 no device.
const PERSON: u8 = 3;
const NO_DEVICE: u8 = 4;

struct Out<'t, 'a> {
    term: &'t mut Terminal<'a>,
}

impl Out<'_, '_> {
    fn line(&mut self, text: &str) {
        let _ = writeln!(self.term.out, "{text}");
        let _ = self.term.out.flush();
    }

    fn part(&mut self, text: &str) {
        let _ = write!(self.term.out, "{text}");
        let _ = self.term.out.flush();
    }

    /// A mark, the fact, and under it what to do, each kept to the terminal's width.
    fn mark(&mut self, mark: &str, fact: &str, fix: Option<&str>) {
        for l in wrap(fact, &format!("  {mark} "), "    ") {
            self.line(&l);
        }
        if let Some(fix) = fix {
            for l in wrap(fix, "    fix: ", "         ") {
                self.line(&l);
            }
        }
    }

    fn check(&mut self, c: &Check) {
        let mark = match c.status {
            Status::Ok => "✓",
            Status::Warn => "!",
            Status::Fail => "✗",
        };
        self.mark(mark, &format!("{} {}", c.name, c.detail), c.fix.as_deref());
    }

    /// Asks `question` with a default of no. `safe` questions are answered by `--yes`; with no terminal, nothing
    /// is asked and the caller stops.
    fn ask(&mut self, question: &str, safe: bool) -> Answer {
        if safe && self.term.yes {
            self.mark("?", &format!("{question} yes (--yes)"), None);
            return Answer::Yes;
        }
        if !self.term.interactive {
            return Answer::NoTerminal;
        }
        let lines = wrap(&format!("{question} [y/N]"), "  ? ", "    ");
        let (last, first) = lines.split_last().unwrap_or((&lines[0], &[]));
        for l in first {
            self.line(l);
        }
        self.part(&format!("{last} "));
        let mut answer = String::new();
        let _ = self.term.input.read_line(&mut answer);
        if matches!(answer.trim(), "y" | "Y" | "yes" | "Yes") {
            Answer::Yes
        } else {
            Answer::No
        }
    }
}

/// `text` broken at spaces into lines of at most `WIDTH` characters, the first after `first`, the rest after `rest`.
fn wrap(text: &str, first: &str, rest: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = first.to_string();
    let mut empty = true;
    for word in text.split(' ') {
        if !empty && line.chars().count() + 1 + word.chars().count() > WIDTH {
            lines.push(std::mem::replace(&mut line, rest.to_string()));
            empty = true;
        }
        if !empty {
            line.push(' ');
        }
        line.push_str(word);
        empty = false;
    }
    lines.push(line);
    lines
}

fn took(since: Instant) -> String {
    let t = since.elapsed();
    if t < Duration::from_secs(10) {
        format!("{:.1} s", t.as_secs_f64())
    } else {
        format!("{} s", t.as_secs())
    }
}

/// What kind of device an id is, in a person's words.
fn kind(id: &str) -> &'static str {
    match id.split_once(':').map(|(p, _)| p) {
        Some("sim") => "Simulator",
        Some("avd") => "emulator",
        Some("android") if id.starts_with("android:emulator-") => "emulator",
        _ => "phone",
    }
}

fn tool_fact(c: &Check) -> String {
    match c.name.as_str() {
        "adb server" => format!(
            "adb server at {}",
            c.detail.split(" at ").nth(1).unwrap_or(&c.detail)
        ),
        "xcode" => c.detail.split(", ").next().unwrap_or_default().to_string(),
        _ => format!("{} {}", c.name, c.detail),
    }
}

/// A label worth tapping on the screen, for the hint.
fn a_label(obs: &Observation) -> Option<String> {
    obs.elements.iter().flatten().find_map(|e| {
        e.actions
            .contains(phonedriver_core::element::Actions::TAP)
            .then(|| e.label.clone())
            .flatten()
            .filter(|l| !l.is_empty() && l.chars().count() <= 24 && !l.contains('"'))
    })
}

/// The sequence. `device` is `--device` when one was given. Returns the exit code.
pub async fn sequence(
    client: &mut Client,
    machine: &dyn Machine,
    term: &mut Terminal<'_>,
    device: Option<&str>,
) -> u8 {
    let started = Instant::now();
    let mut out = Out { term };
    out.line(&format!("phonedriver {VERSION}"));
    let mut listed = match devices(client).await {
        Ok(l) => l,
        Err(e) => {
            out.mark(
                "✗",
                &format!("the daemon did not answer: {}", e.message()),
                e.hint().as_deref(),
            );
            return e.exit_code();
        }
    };
    let named = |l: &[DeviceEntry]| match device {
        Some(want) => l
            .iter()
            .find(|d| crate::daemon::named(want, &d.id, &d.model))
            .cloned(),
        None => l.first().cloned(),
    };
    let mut quiet = named(&listed).is_some();
    if !quiet {
        let tools = machine.tools().await;
        let xcode = tools
            .iter()
            .any(|c| c.name == "xcode" && c.status == Status::Ok);
        let offer = machine.adb_offer().await;
        for c in &tools {
            match c.status {
                Status::Ok => out.mark("✓", &tool_fact(c), None),
                _ if c.name == "adb" && (xcode || offer.is_some()) => {}
                _ => out.check(c),
            }
        }
        if let Some(offer) = offer {
            if xcode {
                out.mark(
                    "·",
                    "adb not installed: only Android needs it, and `phonedriver doctor` offers it",
                    None,
                );
            } else {
                match out.ask(
                    &format!(
                        "adb is not installed. Android needs it; iOS does not. {offer} Install it?"
                    ),
                    false,
                ) {
                    Answer::Yes => match machine.install_adb().await {
                        Ok(adb) => out.mark("✓", &format!("installed {adb}"), None),
                        Err(e) => out.mark("✗", &format!("adb was not installed: {e}"), None),
                    },
                    Answer::No => out.mark("·", "Nothing was downloaded.", None),
                    Answer::NoTerminal => {
                        out.mark(
                            "?",
                            "adb is not installed, and only the person can accept Google's terms for it.",
                            Some(&format!(
                                "Ask them, then run `phonedriver doctor --install-adb`. {offer}"
                            )),
                        );
                        return PERSON;
                    }
                }
            }
        }
    }
    let mut found = named(&listed);
    if found.is_none() {
        match boot(client, &mut out, device).await {
            Ok(Some((id, l))) => {
                found = l.iter().find(|d| d.id == id).cloned();
                listed = l;
            }
            Ok(None) => {}
            Err(e) => {
                out.mark(
                    "✗",
                    &e.message(),
                    Some("`phonedriver devices` lists the connected ones."),
                );
                agents(machine, &mut out);
                return if device.is_some() {
                    NO_DEVICE
                } else {
                    e.exit_code()
                };
            }
        }
    }
    let Some(d) = found else {
        match device {
            Some(want) => out.mark(
                "✗",
                &format!("no device {want:?} is connected or can be started"),
                Some("`phonedriver devices` lists the connected ones, `phonedriver boot` the ones that can be started."),
            ),
            None => out.mark(
                "✗",
                "no phone connected, and none to start",
                Some("Connect a phone with USB debugging on (Android) or Developer Mode on (iPhone), or create a Simulator in Xcode or an emulator in Android Studio, then run `phonedriver start` again."),
            ),
        }
        agents(machine, &mut out);
        return NO_DEVICE;
    };
    quiet &= agents(machine, &mut out);
    let at = Instant::now();
    let snapshot = client
        .call("snapshot", json!({"device": d.id, "elements": true}))
        .await
        .and_then(|r| {
            serde_json::from_value::<Observation>(r)
                .map_err(|e| Failure::Local(format!("the daemon sent an unexpected reply: {e}")))
        });
    let obs = match snapshot {
        Ok(obs) => obs,
        Err(e) => {
            out.mark(
                "✗",
                &format!("{} {}: {}", d.model, d.id, e.message()),
                e.hint().as_deref(),
            );
            for c in machine.probe(&d.id).await {
                if c.status != Status::Ok {
                    out.check(&c);
                }
            }
            return e.exit_code();
        }
    };
    let app = obs
        .header
        .app
        .as_ref()
        .map(|a| a.name.clone().unwrap_or_else(|| a.id.clone()))
        .unwrap_or_else(|| "no app".into());
    let count = obs.elements.as_ref().map_or(0, Vec::len);
    let mut fact = format!(
        "{} · {} · {app} · {}",
        d.model,
        d.os,
        phonedriver_core::render::plural(count as u64, "element")
    );
    if listed.len() > 1 && device.is_none() {
        fact.push_str(&format!(
            " · 1 of {}, `--device` picks another",
            listed.len()
        ));
    }
    if quiet {
        fact.push_str(&format!(" · ready in {}", took(started)));
        out.mark("✓", &fact, None);
        return 0;
    }
    if at.elapsed() >= Duration::from_secs(1) {
        fact.push_str(&format!(" · {}", took(at)));
    }
    out.mark("✓", &fact, None);
    out.line("");
    out.line("  try   phonedriver snapshot");
    if let Some(label) = a_label(&obs) {
        out.line(&format!("        phonedriver tap \"{label}\""));
    }
    out.line("        phonedriver live");
    0
}

async fn devices(client: &mut Client) -> Result<Vec<DeviceEntry>, Failure> {
    let r = client.call("devices", json!({})).await?;
    Ok(serde_json::from_value(r).unwrap_or_default())
}

/// Starts `name`, or with none the first device `boot` lists as off, which the sources order best first: the id it
/// is listed under once on, and the list. `None` when there is nothing to start.
async fn boot(
    client: &mut Client,
    out: &mut Out<'_, '_>,
    name: Option<&str>,
) -> Result<Option<(String, Vec<DeviceEntry>)>, Failure> {
    let (what, ask) = match name {
        Some(name) => (name.to_string(), name.to_string()),
        None => {
            let off = client.call("boot", json!({})).await?;
            let Some(best) = off["off"].as_array().and_then(|a| a.first()).cloned() else {
                return Ok(None);
            };
            let id = text(&best, "id");
            (
                format!(
                    "no phone connected, starting {} ({})",
                    text(&best, "model"),
                    kind(&id)
                ),
                id,
            )
        }
    };
    let at = Instant::now();
    out.part(&format!(
        "  · {}… ",
        if name.is_some() {
            format!("starting {what}")
        } else {
            what
        }
    ));
    let booted = match client.call("boot", json!({"name": ask})).await {
        Ok(b) => b,
        Err(e) => {
            out.line("");
            return Err(e);
        }
    };
    out.line(&if booted["already"] == true {
        "on already".to_string()
    } else {
        took(at)
    });
    Ok(Some((text(&booted, "id"), devices(client).await?)))
}

fn text(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_string()
}

/// `init`'s agents, one line each for the ones found. True when there was nothing to do.
fn agents(machine: &dyn Machine, out: &mut Out<'_, '_>) -> bool {
    let all = machine.agents();
    let home = std::env::home_dir()
        .map(|h| h.display().to_string())
        .filter(|h| h.len() > 1);
    let mut already = Vec::new();
    let mut quiet = true;
    for (name, outcome) in &all {
        match outcome {
            Outcome::NotFound => {}
            Outcome::Already => already.push(*name),
            Outcome::Did(what) => {
                quiet = false;
                out.mark(
                    "✓",
                    &format!(
                        "{name} knows phonedriver; restart it ({})",
                        match &home {
                            Some(h) => what.replace(h.as_str(), "~"),
                            None => what.clone(),
                        }
                    ),
                    None,
                );
            }
            Outcome::NotChanged(why) => {
                quiet = false;
                out.mark("!", &format!("{name} not changed: {why}"), None);
            }
            Outcome::Failed(why) => {
                quiet = false;
                out.mark("✗", &format!("{name}: {why}"), None);
            }
        }
    }
    match already.as_slice() {
        [] => {}
        [one] => out.mark("✓", &format!("{one} knows phonedriver"), None),
        many => out.mark("✓", &format!("{} know phonedriver", many.join(", ")), None),
    }
    if all.iter().all(|(_, o)| *o == Outcome::NotFound) {
        out.mark(
            "·",
            "no agent found on this machine; add phonedriver to your agent's MCP servers: command `phonedriver`, args [\"mcp\"]",
            None,
        );
        return false;
    }
    quiet
}

/// `phonedriver start`.
pub fn run(home: &Path, device: Option<&str>, yes: bool) -> ExitCode {
    use std::io::IsTerminal;
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        eprintln!("error: cannot start the async runtime");
        return ExitCode::from(1);
    };
    let interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let mut stdout = std::io::stdout();
    let mut stdin = std::io::stdin().lock();
    let mut term = Terminal {
        out: &mut stdout,
        input: &mut stdin,
        interactive,
        yes,
    };
    let machine = Here {
        home: home.to_path_buf(),
    };
    let code = rt.block_on(async {
        match Client::connect("start".into()).await {
            Ok(mut client) => sequence(&mut client, &machine, &mut term, device).await,
            Err(e) => {
                eprintln!("error: {}", e.message());
                e.exit_code()
            }
        }
    });
    ExitCode::from(code)
}
