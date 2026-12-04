//! `phonedriver expose <app>`: the saved runs of an app as MCP tools with typed arguments, beside the ordinary
//! tools (decisions D305 to D307).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use phonedriver_core::render::plural;
use serde_json::{Map, Value, json};

use crate::client::{Client, Failure};
use crate::commands::{Globals, Replay, Verb, execute_with, put_display};
use crate::commands::{LaunchVerb, ReplayVerb};
use crate::paths;
use crate::variables::{self, Blank};

/// The arguments every exposed tool takes besides its blanks, so no blank may be named like one.
const OWN: [&str; 3] = ["from", "any_build", "screen"];

/// A description names this many steps, then only the first two and the last.
const NAMED_STEPS: usize = 4;

/// A step in a description is cut at this many characters: a typed sentence is not what a model chooses by.
const STEP_CHARS: usize = 50;
/// How much of what a run's last step changed a reply shows when its end proves nothing (D308).
const CHANGED_LINES: usize = 4;
const LINE_CHARS: usize = 60;

/// A tool name, as the MCP specification and the clients that check it allow.
const NAME_CHARS: usize = 64;

/// One saved run of the app, as the tool it is.
#[derive(Debug)]
pub struct Run {
    pub(crate) name: String,
    /// The app a call opens before step 1, when the run does not open it itself (as `launch` with a path does).
    open_first: Option<String>,
    /// The file as a person finds it: `paths/<app id>/<file>`.
    pub(crate) shown: String,
    file: PathBuf,
    steps: Vec<Value>,
    blanks: Vec<Blank>,
    /// Each step that types a secret, and the variable it reads.
    secrets: Vec<(usize, String)>,
    description: String,
}

/// What a call asked for, its arguments checked against the run.
pub(crate) struct Call {
    vars: Vec<(String, String)>,
    pub(crate) from: usize,
    any_build: bool,
    screen: bool,
}

/// The runs saved for `app` under `paths/<app>/` in `folder`, one tool each, in name order. A folder with none, a
/// file whose name is no tool name or is an ordinary tool's, two files that make one name, a blank named like an
/// argument every tool takes, and a secret step that names no variable a replay may read are refused, with the file.
pub fn read(folder: &Path, app: &str) -> Result<Vec<Run>, String> {
    if app.is_empty() || app.starts_with('.') || app.contains(['/', '\\', ':']) {
        return Err(format!(
            "{app:?} is not an app id: give the name of its folder under {}/",
            paths::DIR
        ));
    }
    let dir = folder.join(paths::DIR).join(app);
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "steps"))
        .collect();
    files.sort();
    if files.is_empty() {
        let others: Vec<String> = std::fs::read_dir(folder.join(paths::DIR))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| {
                std::fs::read_dir(e.path())
                    .into_iter()
                    .flatten()
                    .flatten()
                    .any(|f| f.path().extension().is_some_and(|x| x == "steps"))
            })
            .filter_map(|e| e.file_name().to_str().map(str::to_string))
            .collect();
        let elsewhere = if others.is_empty() {
            String::new()
        } else {
            format!(" This folder has saved runs for {}.", others.join(", "))
        };
        return Err(format!(
            "no saved runs for {app} in {}: do the task once with phonedriver, then `phonedriver save {}/{app}/<name>.steps`; each file there is a tool.{elsewhere}",
            dir.display(),
            paths::DIR
        ));
    }
    let ordinary = crate::mcp::tool_names();
    let mut runs: Vec<Run> = Vec::new();
    for file in files {
        let shown = format!(
            "{}/{app}/{}",
            paths::DIR,
            file.file_name().unwrap_or_default().to_string_lossy()
        );
        let run = Run::read(file, shown, app)?;
        if ordinary.contains(&run.name) {
            return Err(format!(
                "{}: {} is already a tool of this server; rename the file",
                run.shown, run.name
            ));
        }
        if let Some(twin) = runs.iter().find(|r| r.name == run.name) {
            return Err(format!(
                "{} and {} would both be the tool {}; rename one",
                twin.shown, run.shown, run.name
            ));
        }
        runs.push(run);
    }
    Ok(runs)
}

/// `phonedriver expose <app>`: the MCP server on stdio, with the runs of `app` in the working directory; with
/// `list`, the tools as a person reads them.
pub fn run(device: Option<String>, app: &str, list: bool) -> ExitCode {
    let folder = match std::env::current_dir() {
        Ok(f) => f,
        Err(e) => {
            eprintln!("error: cannot read the working directory: {e}");
            return ExitCode::from(1);
        }
    };
    match read(&folder, app) {
        Ok(runs) if list => {
            print!("{}", listing(app, &runs));
            ExitCode::SUCCESS
        }
        Ok(runs) => crate::mcp::serve(device, Some((folder, app.to_string(), runs))),
        Err(why) => {
            eprintln!("error: {why}");
            ExitCode::from(2)
        }
    }
}

/// The file's name as a tool name: `-`, `.` and spaces become `_`; what is left must be letters, digits and `_`,
/// not starting with a digit.
fn tool_name(stem: &str) -> Option<String> {
    let name: String = stem
        .chars()
        .map(|c| if matches!(c, '-' | '.' | ' ') { '_' } else { c })
        .collect();
    let first = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    let rest = name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    (first && rest && name.len() <= NAME_CHARS).then_some(name)
}

impl Run {
    fn read(file: PathBuf, shown: String, app: &str) -> Result<Run, String> {
        let stem = file
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        let name = tool_name(stem).ok_or_else(|| {
            format!(
                "{shown}: {stem:?} cannot be a tool name, which is letters, digits and _ (a - or . becomes _), not starting with a digit, at most {NAME_CHARS}; rename the file"
            )
        })?;
        let text =
            std::fs::read_to_string(&file).map_err(|e| format!("cannot read {shown}: {e}"))?;
        let steps = text
            .lines()
            .enumerate()
            .filter(|(_, l)| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
            .map(|(i, l)| {
                serde_json::from_str::<Value>(l)
                    .map_err(|e| format!("line {} of {shown} is not a step: {e}", i + 1))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let given = [(variables::RUN.to_string(), String::new())].into();
        let blanks = variables::fill(&steps, 1, &given).err().unwrap_or_default();
        if let Some(b) = blanks.iter().find(|b| OWN.contains(&b.name.as_str())) {
            return Err(format!(
                "{shown} has a blank {{{{{}}}}}, and every exposed tool takes `{}` for itself; rename the blank",
                b.name, b.name
            ));
        }
        let secrets = secrets(&steps).map_err(|why| format!("{shown}: {why}"))?;
        let description = describe(&steps, &blanks, &secrets);
        let opens = paths::opens(&text);
        Ok(Run {
            name,
            open_first: (!opens).then(|| app.to_string()),
            shown,
            file,
            steps,
            blanks,
            secrets,
            description,
        })
    }

    /// The tool as `tools/list` gives it: each blank a required string, with its example.
    pub(crate) fn tool(&self) -> rmcp::model::Tool {
        let mut props = Map::new();
        for b in &self.blanks {
            let mut p = json!({"type": "string"});
            if let Some(e) = &b.example {
                p["description"] = json!(format!("like {e:?}"));
            }
            props.insert(b.name.clone(), p);
        }
        props.insert(
            "screen".into(),
            json!({"type": "boolean", "description": "also the whole screen"}),
        );
        let mut schema = json!({"type": "object", "properties": props});
        if !self.blanks.is_empty() {
            schema["required"] = json!(self.blanks.iter().map(|b| &b.name).collect::<Vec<_>>());
        }
        let schema = schema.as_object().cloned().unwrap_or_default();
        rmcp::model::Tool::new(
            self.name.clone(),
            self.description.clone(),
            Arc::new(schema),
        )
        .with_annotations(
            rmcp::model::ToolAnnotations::with_title(self.shown.clone())
                .read_only(false)
                .destructive(true)
                .idempotent(false)
                .open_world(true),
        )
    }

    /// The arguments of a call, refused before anything runs when one is unknown, a blank the steps to run use is
    /// missing, or a secret they type has no value where the server runs.
    pub(crate) fn call(&self, args: &Map<String, Value>) -> Result<Call, String> {
        let total = self.steps.len();
        let mut call = Call {
            vars: Vec::new(),
            from: 1,
            any_build: false,
            screen: false,
        };
        let flag = |key: &str, v: &Value| {
            v.as_bool()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                .ok_or_else(|| format!("`{key}` is true or false"))
        };
        for (key, value) in args {
            match key.as_str() {
                "from" => {
                    call.from = value
                        .as_u64()
                        .filter(|n| (1..=total as u64).contains(n))
                        .ok_or_else(|| format!("`from` is a step from 1 to {total}"))?
                        as usize;
                }
                "any_build" => call.any_build = flag(key, value)?,
                "screen" => call.screen = flag(key, value)?,
                blank if self.blanks.iter().any(|b| b.name == blank) => {
                    let text = match value {
                        Value::String(s) => s.clone(),
                        Value::Number(_) | Value::Bool(_) => value.to_string(),
                        _ => return Err(format!("`{blank}` is text")),
                    };
                    call.vars.push((blank.to_string(), text));
                }
                other => {
                    let mut takes: Vec<&str> =
                        self.blanks.iter().map(|b| b.name.as_str()).collect();
                    takes.extend(OWN);
                    return Err(format!(
                        "{} takes {}, not `{other}`",
                        self.name,
                        takes.join(", ")
                    ));
                }
            }
        }
        let mut given: BTreeMap<String, String> = call.vars.iter().cloned().collect();
        given.insert(variables::RUN.into(), String::new());
        if let Err(missing) = variables::fill(&self.steps, call.from, &given) {
            let named: Vec<String> = missing
                .iter()
                .map(|b| match &b.example {
                    Some(e) => format!("{} (like {e:?})", b.name),
                    None => b.name.clone(),
                })
                .collect();
            return Err(format!(
                "{} needs {}; nothing ran",
                self.name,
                named.join(", ")
            ));
        }
        for (n, var) in self.secrets.iter().filter(|(n, _)| *n >= call.from) {
            if std::env::var(var).map_or(true, |v| v.is_empty()) {
                return Err(format!(
                    "{} types a secret from {var} at step {n}, and {var} is not set where this server runs: set it in the server's `env`, never in an argument; nothing ran",
                    self.name
                ));
            }
        }
        Ok(call)
    }

    /// Goes down the run from step `from`. With an approval in `g` the step it was given for runs alone, so it
    /// covers no other tap; the steps after it run without it. The answer is one line, where the run ended; a
    /// failure keeps the guard's refusal as it is, so the server can ask, and otherwise says how to go on.
    pub(crate) async fn go(
        &self,
        call: &Call,
        client: &mut Client,
        from: usize,
        g: &Globals,
        started: std::time::Instant,
    ) -> Result<String, Failure> {
        let total = self.steps.len();
        let approved = g.approval.is_some();
        if let Some(app) = self.open_first.as_ref().filter(|_| from == 1 && !approved) {
            let open = Verb::Launch(LaunchVerb {
                app: app.clone(),
                grant: Vec::new(),
                restart: false,
                path: None,
                vars: Vec::new(),
                jump: None,
                source: false,
            });
            Box::pin(execute_with(client, open, None, g)).await?;
        }
        let mut parts = Vec::new();
        if approved {
            parts.push(Box::pin(self.part(client, call, from, Some(from), g)).await?);
            if from < total {
                let mut plain = g.clone();
                plain.approval = None;
                plain.approved = None;
                parts.push(Box::pin(self.part(client, call, from + 1, None, &plain)).await?);
            }
        } else {
            parts.push(Box::pin(self.part(client, call, from, None, g)).await?);
        }
        let last = parts.last().cloned().unwrap_or_default();
        let ran = total + 1 - call.from;
        let verified: u64 = parts.iter().filter_map(|p| p["verified"].as_u64()).sum();
        let mut line = match last["arrived"].as_str() {
            Some(text) if last["also_before"] == true => {
                format!("ended on {text:?}, on screen before the last step too ·")
            }
            Some(text) => format!("arrived at {text:?} ·"),
            None => "ran".into(),
        };
        line.push_str(&format!(
            " {} in {:.1} s",
            plural(ran as u64, "step"),
            started.elapsed().as_secs_f64()
        ));
        if verified > 0 {
            line.push_str(&format!(", {} verified", plural(verified, "typed text")));
        }
        let mut changed = Vec::new();
        if let Some(act) = last.get("last_act") {
            let (did, lines) = last_step(act);
            line.push_str(&format!(" · last step: {did}"));
            changed = lines;
        } else if last["arrived"].is_null()
            && let Some(step) = self.steps.last()
        {
            line.push_str(&format!("; last: {}", cut(&Replay::describe(step))));
        }
        if approved {
            line.push_str(" · approved by the human");
        }
        if let Some(run) = last["run"].as_str() {
            line.push_str(&format!(" (run {run})"));
        }
        if !call.screen {
            for l in changed {
                line.push('\n');
                line.push_str(&l);
            }
        }
        if call.screen {
            let mut params = json!({"elements": true});
            if let Some(d) = &g.device {
                params["device"] = json!(d);
            }
            put_display(&mut params, g.display);
            let screen = client.call("snapshot", params).await?;
            line.push('\n');
            line.push_str(screen["text"].as_str().unwrap_or_default());
        }
        Ok(line)
    }

    async fn part(
        &self,
        client: &mut Client,
        call: &Call,
        from: usize,
        until: Option<usize>,
        g: &Globals,
    ) -> Result<Value, Failure> {
        let verb = Verb::Replay(ReplayVerb {
            file: self.file.clone(),
            from,
            screens: None,
            vars: call.vars.clone(),
            any_build: call.any_build,
            until,
            keep_going: false,
            heal: false,
            write: false,
            people: Vec::new(),
            profiles: Vec::new(),
            env: None,
            no_env: true,
            chaos: None,
            persona: Vec::new(),
            invariants: Vec::new(),
        });
        let mut g = g.clone();
        g.json = true;
        let out = Box::pin(execute_with(client, verb, None, &g))
            .await
            .map_err(|f| self.drift(f))?;
        serde_json::from_str(&out)
            .map_err(|e| Failure::Local(format!("the replay sent an unexpected reply: {e}")))
    }

    /// A stopped replay's failure with the way on in this server's words: finish the step with the ordinary tools,
    /// then call this tool with `from`, or that nothing is left. The guard's refusal is kept as it is.
    fn drift(&self, f: Failure) -> Failure {
        let Failure::Rpc(mut e) = f else { return f };
        if e.code == crate::mcp::NEEDS_APPROVAL || crate::commands::about_the_device(e.code) {
            return Failure::Rpc(e);
        }
        let total = self.steps.len();
        let hint = match e.data["step"].as_u64().map(|n| n as usize) {
            Some(n) if n < total => format!(
                "Finish step {n} by hand with the tools here, then call {} with from: {} for the {} left.",
                self.name,
                n + 1,
                plural((total - n) as u64, "step")
            ),
            Some(n) if paths::arrival(&self.steps[n - 1]).is_some() => {
                "Every step before it ran and nothing was tapped after it, so nothing is left: go on by hand from the screen above.".into()
            }
            Some(n) => format!("Do step {n} by hand; it was the last, so nothing is left."),
            None if e.data["hint"].as_str().is_some_and(|h| h.contains("any-build")) => format!(
                "To run it on this build, call {} with any_build: true; or save the run again on it.",
                self.name
            ),
            None => return Failure::Rpc(e),
        };
        if let Some(data) = e.data.as_object_mut() {
            data.insert("hint".into(), json!(hint));
        }
        Failure::Rpc(e)
    }
}

/// The tools as `--list` prints them: each with its arguments, the examples, its description and its file.
fn listing(app: &str, runs: &[Run]) -> String {
    let mut out = format!(
        "{} from {}/{app}, beside phonedriver's own tools:\n",
        plural(runs.len() as u64, "tool"),
        paths::DIR
    );
    for run in runs {
        let names: Vec<&str> = run.blanks.iter().map(|b| b.name.as_str()).collect();
        out.push_str(&format!("\n{}({})\n", run.name, names.join(", ")));
        for b in &run.blanks {
            match &b.example {
                Some(e) => out.push_str(&format!("  {}: like {e:?}\n", b.name)),
                None => out.push_str(&format!("  {}\n", b.name)),
            }
        }
        out.push_str(&format!("  {}\n  {}\n", run.description, run.shown));
    }
    out
}

/// What the server's instructions say of the runs, in place of the saved paths of D131.
pub(crate) fn instructions(app: &str, runs: &[Run]) -> String {
    let names: Vec<&str> = runs.iter().map(|r| r.name.as_str()).collect();
    format!(
        " The tools {} are saved runs of {app}: one call goes down a whole run and answers where it arrived. When one ends where you want, call it first.",
        names.join(", ")
    )
}

/// Each step that types a secret and the variable it names, which must be one a replay may read.
fn secrets(steps: &[Value]) -> Result<Vec<(usize, String)>, String> {
    let mut found = Vec::new();
    for (i, step) in steps.iter().enumerate() {
        let action = &step["params"]["action"];
        let typed = (action["kind"] == "type" && action["secret"] == true).then_some(action);
        let set = action["fields"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|f| action["kind"] == "set" && f["secret"] == true);
        for secret in typed.into_iter().chain(set) {
            let Some(var) = secret["secret_env"].as_str() else {
                return Err(format!(
                    "step {} types a secret and names no variable: add \"secret_env\": \"{}1\" to it",
                    i + 1,
                    variables::SECRET_PREFIX
                ));
            };
            if !var.starts_with(variables::SECRET_PREFIX) {
                return Err(format!(
                    "step {} types a secret from {var}, and a replay reads only variables that begin {}; rename it in the file",
                    i + 1,
                    variables::SECRET_PREFIX
                ));
            }
            found.push((i + 1, var.to_string()));
        }
    }
    Ok(found)
}

/// One line a model chooses by: how many steps, what they do (blanks as `<name>`), where the run arrives, and the
/// variables a secret is read from.
fn describe(steps: &[Value], blanks: &[Blank], secrets: &[(usize, String)]) -> String {
    let mut shown: BTreeMap<String, String> = blanks
        .iter()
        .map(|b| (b.name.clone(), format!("<{}>", b.name)))
        .collect();
    shown.insert(variables::RUN.into(), "<run>".into());
    let steps = variables::fill(steps, 1, &shown)
        .map(|(s, _)| s)
        .unwrap_or_else(|_| steps.to_vec());
    let doing: Vec<String> = steps
        .iter()
        .filter(|s| paths::arrival(s).is_none())
        .map(|s| cut(&Replay::describe(s)))
        .collect();
    let named = if doing.len() <= NAMED_STEPS {
        doing.join(", ")
    } else {
        format!("{}, {}, …, {}", doing[0], doing[1], doing[doing.len() - 1])
    };
    let arrives = steps
        .last()
        .and_then(paths::arrival)
        .map(|t| format!(" → {t:?}"))
        .unwrap_or_default();
    let mut d = format!("{}: {named}{arrives}", plural(steps.len() as u64, "step"));
    if !secrets.is_empty() {
        let mut vars: Vec<&str> = secrets.iter().map(|(_, v)| v.as_str()).collect();
        vars.dedup();
        d.push_str(&format!(
            ". Needs {} set where this server runs",
            vars.join(", ")
        ));
    }
    d
}

/// The last step's own result, as a tap answers it, for a run whose end proves nothing: what it did, or that it
/// changed nothing on screen, and the first `CHANGED_LINES` elements of what it changed (a new screen's header of
/// device and app is left out).
fn last_step(act: &Value) -> (String, Vec<String>) {
    let summary = act["summary"].as_str().unwrap_or("the last step");
    if act["changed"] == false {
        return (
            format!("{summary}, which changed nothing on screen"),
            Vec::new(),
        );
    }
    let did = crate::commands::show_action(act, false)
        .ok()
        .and_then(|t| {
            t.lines()
                .next()
                .map(|l| l.trim_start_matches("ok ").to_string())
        })
        .unwrap_or_else(|| summary.to_string());
    let all: Vec<&str> = act["observation"]["text"]
        .as_str()
        .unwrap_or_default()
        .lines()
        .filter(|l| l.contains("@e"))
        .collect();
    let mut lines: Vec<String> = all
        .iter()
        .take(CHANGED_LINES)
        .map(|l| cut_to(l, LINE_CHARS))
        .collect();
    if all.len() > CHANGED_LINES {
        lines.push(format!(
            "… {} not shown",
            plural((all.len() - CHANGED_LINES) as u64, "line")
        ));
    }
    (did, lines)
}

fn cut(text: &str) -> String {
    cut_to(text, STEP_CHARS)
}

fn cut_to(text: &str, most: usize) -> String {
    if text.chars().count() <= most {
        return text.to_string();
    }
    let mut s: String = text.chars().take(most - 1).collect();
    s.push('…');
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_name_is_a_tool_name_with_dashes_and_dots_as_underscores() {
        assert_eq!(tool_name("sign-up").as_deref(), Some("sign_up"));
        assert_eq!(tool_name("open.settings").as_deref(), Some("open_settings"));
        assert_eq!(tool_name("_x2").as_deref(), Some("_x2"));
        assert_eq!(tool_name("2fa"), None);
        assert_eq!(tool_name("café"), None);
        assert_eq!(tool_name(""), None);
        assert_eq!(tool_name(&"a".repeat(65)), None);
    }

    #[test]
    fn a_long_run_is_described_by_its_first_two_steps_and_its_last() {
        let tap = |t: &str| json!({"method": "act", "params": {"action": {"kind": "tap", "target": {"text": t}}}});
        let steps = vec![tap("A"), tap("B"), tap("C"), tap("D"), tap("E")];
        assert_eq!(
            describe(&steps, &[], &[]),
            "5 steps: tap \"A\", tap \"B\", …, tap \"E\""
        );
    }
}
