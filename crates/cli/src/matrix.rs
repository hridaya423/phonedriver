//! `matrix` and `i18n` (decision D468 to D470): one saved run under every combination of locale, theme, font scale,
//! time zone, clock, time, battery, Wi-Fi and network (decision D1143), on one device after another or on several at
//! once, and what each run showed.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use base64::Engine;
use phonedriver_core::geometry::{Rect, Size};
use phonedriver_core::l10n::{self, Clipped};
use serde_json::{Value, json};

use crate::client::{Client, Failure};
use crate::commands::{Globals, Replay, pin_for_a_run, put_back_after_a_run};
use crate::fanout::Queue;
use crate::wire::{LAYOUT_UNCHECKED, LAYOUT_WINDOW_CHANGED};
use phonedriver_core::render::plural;

/// The settings a matrix varies, each with the values to give it.
pub type Axes = Vec<(&'static str, Vec<String>)>;

/// The axis that puts the device on a network through `network`, not through `env`.
pub const NETWORK: &str = "network";

/// A network a cell runs on, as `network` names it, or `full`, the device's own network without shaping.
pub fn network(value: &str) -> Result<String, String> {
    if value.eq_ignore_ascii_case("full") {
        return Ok("full".into());
    }
    phonedriver_core::sensor::Link::parse(value)
        .map(|link| link.name().to_string())
        .map_err(|why| format!("--network: {why}"))
}

pub struct Args {
    pub file: PathBuf,
    pub axes: Axes,
    pub on: Vec<String>,
    pub text: bool,
    pub keep: Vec<String>,
    pub out: Option<PathBuf>,
    pub vars: Vec<(String, String)>,
    /// The test personas (D536) the run is repeated with: each fills the blanks of the steps with its values.
    pub personas: Vec<String>,
    /// Check each screen as `snapshot --layout` does (D586).
    pub layout: bool,
    /// With `layout`: list the contrast findings on stock iOS controls too (D746).
    pub all: bool,
}

#[derive(Clone)]
struct Cell {
    id: String,
    pairs: Vec<(String, String)>,
    locale: Option<String>,
    persona: Option<String>,
    /// The network the cell runs on, `full` for the device's own.
    network: Option<String>,
}

/// What the screen after each step of a run showed.
pub struct Seen {
    pub step: usize,
    pub texts: Vec<String>,
    pub clipped: Vec<Clipped>,
    /// The layout findings, each a kind and its line without refs, which differ from run to run.
    pub drawn: Vec<(&'static str, String)>,
    /// The contrast findings on stock iOS controls (D746), each its line and ratio.
    pub stock: Vec<(String, f32)>,
    /// Why the layout check of this screen could not be made, whole or in part.
    pub unchecked: Option<String>,
}

/// Reads the screen after each step of a replay, for the checks of `--text`.
pub struct Probe {
    pub seen: Mutex<Vec<Seen>>,
    pub shots: Option<(PathBuf, String)>,
    pub text: bool,
    pub layout: bool,
}

impl Probe {
    pub async fn look(
        &self,
        client: &mut Client,
        with: &(dyn Fn(Value) -> Value + Sync),
        step: usize,
    ) {
        let read = |no_settle: bool| {
            with(json!({"elements": true, "no_settle": no_settle, "layout": self.layout}))
        };
        let mut snap = client.call("snapshot", read(true)).await;
        // A permission dialog opened between the tree and the picture (the testbed's `map` screen, API 37 emulator):
        // one more look, after the screen has settled.
        if snap.as_ref().is_ok_and(|s| moved(&s["layout"])) {
            snap = client.call("snapshot", read(false)).await;
        }
        let snap = match snap {
            Ok(snap) => snap,
            Err(f) => {
                if self.layout {
                    let why = f.message().lines().next().unwrap_or_default().to_string();
                    self.saw(Seen {
                        step,
                        texts: Vec::new(),
                        clipped: Vec::new(),
                        drawn: Vec::new(),
                        stock: Vec::new(),
                        unchecked: Some(why),
                    });
                }
                return;
            }
        };
        let mut leaves: Vec<(String, Rect)> = Vec::new();
        let mut texts: Vec<String> = Vec::new();
        for e in snap["elements"].as_array().into_iter().flatten() {
            let text = e["label"]
                .as_str()
                .or_else(|| e["value"].as_str())
                .map(str::trim)
                .filter(|t| !t.is_empty());
            let Some(text) = text else { continue };
            if !texts.iter().any(|t| t == text) {
                texts.push(text.to_string());
            }
            let b = &e["bounds"];
            if e["children"].as_array().is_none_or(Vec::is_empty) {
                leaves.push((
                    text.to_string(),
                    Rect {
                        x: b["x"].as_f64().unwrap_or(0.0) as f32,
                        y: b["y"].as_f64().unwrap_or(0.0) as f32,
                        w: b["w"].as_f64().unwrap_or(0.0) as f32,
                        h: b["h"].as_f64().unwrap_or(0.0) as f32,
                    },
                ));
            }
        }
        let clipped = if self.text {
            self.clipped(client, with, &leaves, step).await
        } else {
            Vec::new()
        };
        let (drawn, stock) = drawn(&snap["layout"]);
        if !drawn.is_empty()
            && let Some((_, bytes)) = self.picture(client, with).await
        {
            self.keep(step, bytes);
        }
        self.saw(Seen {
            step,
            texts,
            clipped,
            drawn,
            stock,
            unchecked: unchecked(&snap["layout"]),
        });
    }

    fn saw(&self, seen: Seen) {
        self.seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(seen);
    }

    async fn picture(
        &self,
        client: &mut Client,
        with: &(dyn Fn(Value) -> Value + Sync),
    ) -> Option<(Value, Vec<u8>)> {
        let shot = client
            .call("screenshot", with(json!({"inline": true})))
            .await
            .ok()?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(shot["data_b64"].as_str()?)
            .ok()?;
        Some((shot, bytes))
    }

    fn keep(&self, step: usize, png: Vec<u8>) {
        if let Some((dir, id)) = &self.shots {
            let _ = std::fs::write(dir.join(format!("{id}-step{step}.png")), png);
        }
    }

    async fn clipped(
        &self,
        client: &mut Client,
        with: &(dyn Fn(Value) -> Value + Sync),
        leaves: &[(String, Rect)],
        step: usize,
    ) -> Vec<Clipped> {
        let Some((shot, bytes)) = self.picture(client, with).await else {
            return Vec::new();
        };
        let scale = shot["scale"].as_f64().filter(|s| *s > 0.0).unwrap_or(1.0) as f32;
        let screen = Size {
            w: shot["width"].as_f64().unwrap_or(0.0) as f32 / scale,
            h: shot["height"].as_f64().unwrap_or(0.0) as f32 / scale,
        };
        let png = bytes.clone();
        let Ok(Ok(boxes)) =
            tokio::task::spawn_blocking(move || crate::ocr::recognize(&png, screen)).await
        else {
            return Vec::new();
        };
        let found = l10n::clipped(leaves, &boxes);
        if !found.is_empty() {
            self.keep(step, bytes);
        }
        found
    }
}

const DRAWN: [&str; 5] = ["overlap", "cut", "offscreen", "contrast", "frozen"];

fn unchecked(layout: &Value) -> Option<String> {
    let said = layout
        .as_array()?
        .iter()
        .find(|f| f["kind"] == LAYOUT_UNCHECKED)?;
    said["line"].as_str().map(str::to_string)
}

fn moved(layout: &Value) -> bool {
    unchecked(layout).is_some_and(|why| why == LAYOUT_WINDOW_CHANGED)
}

/// A screen's findings: the app's own, each a kind and its line, and the contrast findings on stock iOS controls, each
/// its line and ratio.
type Split = (Vec<(&'static str, String)>, Vec<(String, f32)>);

fn drawn(layout: &Value) -> Split {
    let unref = |line: &str| {
        line.split(' ')
            .filter(|w| {
                !w.strip_prefix("@e").is_some_and(|n| {
                    !n.is_empty() && n.trim_end_matches(':').parse::<u32>().is_ok()
                })
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut own = Vec::new();
    let mut stock = Vec::new();
    for f in layout.as_array().into_iter().flatten() {
        let Some(kind) = DRAWN.iter().find(|k| f["kind"] == **k) else {
            continue;
        };
        let Some(line) = f["line"].as_str() else {
            continue;
        };
        let mut line = unref(line);
        if let Some(fix) = f["fix"].as_str() {
            line.push_str(&format!(" ({fix})"));
        }
        match f["stock_ratio"].as_f64() {
            Some(ratio) => stock.push((line, ratio as f32)),
            None => own.push((*kind, line)),
        }
    }
    (own, stock)
}

struct Outcome {
    cell: Cell,
    failed: Option<String>,
    shot: Option<String>,
    seen: Vec<Seen>,
}

fn product(axes: &Axes) -> Vec<Vec<(&'static str, String)>> {
    axes.iter().fold(vec![Vec::new()], |acc, (key, values)| {
        acc.iter()
            .flat_map(|row| {
                values.iter().map(move |v| {
                    let mut row = row.clone();
                    row.push((*key, v.clone()));
                    row
                })
            })
            .collect()
    })
}

fn cells(axes: &Axes, base: &[(String, String)]) -> Vec<Cell> {
    product(axes)
        .into_iter()
        .map(|row| {
            let id = row
                .iter()
                .map(|(_, v)| v.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            let mut pairs: Vec<(String, String)> = base
                .iter()
                .filter(|(k, _)| !row.iter().any(|(rk, _)| rk == k))
                .cloned()
                .collect();
            pairs.extend(
                row.iter()
                    .filter(|(k, v)| {
                        !matches!(*k, "persona" | NETWORK) && !(*k == "size" && v == "default")
                    })
                    .map(|(k, v)| (k.to_string(), v.clone())),
            );
            Cell {
                id,
                locale: row
                    .iter()
                    .find(|(k, _)| *k == "locale")
                    .map(|(_, v)| v.clone()),
                persona: row
                    .iter()
                    .find(|(k, _)| *k == "persona")
                    .map(|(_, v)| v.clone()),
                network: row
                    .iter()
                    .find(|(k, _)| *k == NETWORK)
                    .map(|(_, v)| v.clone()),
                pairs,
            }
        })
        .collect()
}

fn slug(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

fn vars_of(args: &Args, persona: Option<&str>) -> Vec<(String, String)> {
    let mut vars = persona
        .and_then(phonedriver_core::personas::get)
        .map(|p| p.vars())
        .unwrap_or_default();
    vars.extend(args.vars.clone());
    vars
}

async fn run_cell(
    client: &mut Client,
    device: &Option<String>,
    args: &Args,
    cell: Cell,
    out: &Path,
) -> Outcome {
    let with = |mut p: Value| {
        if let Some(d) = device {
            p["device"] = json!(d);
        }
        p
    };
    let act = |action: Value| with(json!({"action": action, "settle": true}));
    let fail = |cell: Cell, why: String| Outcome {
        cell,
        failed: Some(why),
        shot: None,
        seen: Vec::new(),
    };
    let pinned = !cell.pairs.is_empty();
    if pinned
        && let Err(f) = pin_for_a_run(client, &with, Path::new("this cell"), &cell.pairs).await
    {
        return fail(cell, f.message());
    }
    let shaped = cell.network.as_deref().filter(|n| *n != "full");
    let put_back = async |client: &mut Client| {
        let network = match shaped {
            Some(_) => client
                .call("network", with(json!({"clear": true})))
                .await
                .map(drop)
                .map_err(|f| format!("the network was not put back: {}", f.message())),
            None => Ok(()),
        };
        let env = if pinned {
            put_back_after_a_run(client, &with).await.map(drop)
        } else {
            Ok(())
        };
        [network.err(), env.err()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
    };
    let set = match &cell.network {
        Some(name) => client
            .call(
                "network",
                with(json!({"profile": name, "scoped": shaped.is_some()})),
            )
            .await
            .map(drop)
            .map_err(|f| format!("the network {name} was not set: {}", f.message())),
        None => Ok(()),
    };
    let read = set.and_then(|()| {
        Replay::read(&args.file, 1, vars_of(args, cell.persona.as_deref())).map_err(|f| f.message())
    });
    let mut run = match read {
        Ok(run) => run,
        Err(why) => {
            let back = put_back(client).await;
            let why = std::iter::once(why)
                .chain(back)
                .collect::<Vec<_>>()
                .join("; ");
            return fail(cell.clone(), why);
        }
    };
    run.probe = (args.text || args.layout).then(|| Probe {
        seen: Mutex::new(Vec::new()),
        shots: Some((out.to_path_buf(), slug(&cell.id))),
        text: args.text,
        layout: args.layout,
    });
    let played = run.play(client, &act, &with, true).await;
    let mut shot = None;
    let failed = match played {
        Ok(_) => None,
        Err(f) => {
            if let Ok(r) = client
                .call("screenshot", with(json!({"inline": true})))
                .await
                && let Some(bytes) = r["data_b64"]
                    .as_str()
                    .and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok())
            {
                let path = out.join(format!("{}.png", slug(&cell.id)));
                if std::fs::write(&path, bytes).is_ok() {
                    shot = Some(path.display().to_string());
                }
            }
            Some(f.message().lines().next().unwrap_or_default().to_string())
        }
    };
    let back = put_back(client).await;
    let failed = match (failed, back.is_empty()) {
        (f, true) => f,
        (f, false) => Some(f.into_iter().chain(back).collect::<Vec<_>>().join("; ")),
    };
    let seen = run
        .probe
        .map(|p| p.seen.into_inner().unwrap_or_else(|e| e.into_inner()))
        .unwrap_or_default();
    Outcome {
        cell,
        failed,
        shot,
        seen,
    }
}

/// A device of `--on` that could not be reached: before its first run, or after one that failed.
struct Lost {
    device: String,
    why: String,
    ran: bool,
}

impl Lost {
    fn line(&self) -> String {
        match self.ran {
            true => format!(
                "{} stopped answering after a failed run and took no more: {}",
                self.device, self.why
            ),
            false => format!("{} took no run: {}", self.device, self.why),
        }
    }
}

/// Whether the daemon can connect to `device` and read its screen now.
async fn answers(client: &mut Client, device: &str) -> Result<(), String> {
    client
        .call("health", json!({"device": device}))
        .await
        .map(drop)
        .map_err(|f| f.message().lines().next().unwrap_or_default().to_string())
}

/// The runs of one device: the next of `queue` whenever it is free. A device that no longer answers after a failed
/// run takes no more, so the others do the rest (decision D1179).
async fn work(
    session: String,
    device: Option<String>,
    args: std::sync::Arc<Args>,
    queue: std::sync::Arc<Queue<Cell>>,
    out: PathBuf,
    done: Done,
) -> Option<Lost> {
    let gone = |why: String, ran: bool| {
        Some(Lost {
            device: device.clone().unwrap_or_else(|| "the device".into()),
            why,
            ran,
        })
    };
    let mut client = match Client::connect(session).await {
        Ok(c) => c,
        Err(f) => return gone(f.message(), false),
    };
    while let Some(cell) = queue.take() {
        let outcome = run_cell(&mut client, &device, &args, cell, &out).await;
        let failed = outcome.failed.is_some();
        done.lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((device.clone(), outcome));
        if failed
            && !args.on.is_empty()
            && let Some(name) = &device
            && let Err(why) = answers(&mut client, name).await
        {
            return gone(why, true);
        }
    }
    None
}

/// The runs finished so far, by device, kept as each ends so a worker that stops short loses none of them.
type Done = std::sync::Arc<std::sync::Mutex<Vec<(Option<String>, Outcome)>>>;

pub async fn run(client: &mut Client, g: &Globals, args: Args) -> Result<String, Failure> {
    let steps = &args.file;
    let base = crate::envfile::chosen(steps, None, false)
        .map_err(Failure::Local)?
        .map(|(_, pairs)| pairs)
        .unwrap_or_default();
    check_personas(&args)?;
    let mut axes = args.axes.clone();
    if !args.personas.is_empty() {
        axes.push(("persona", args.personas.clone()));
    }
    let all = cells(&axes, &base);
    if all.is_empty() || (args.axes.is_empty() && args.personas.is_empty()) {
        return Err(Failure::Local(
            "matrix needs at least one list of values, such as `--locale en-US,de-DE --theme light,dark`".into(),
        ));
    }
    for cell in &all {
        Replay::read(steps, 1, vars_of(&args, cell.persona.as_deref()))?;
    }
    let devices: Vec<Option<String>> = if args.on.is_empty() {
        vec![g.device.clone()]
    } else {
        args.on.iter().cloned().map(Some).collect()
    };
    let mut lost: Vec<Lost> = Vec::new();
    let mut reached = Vec::new();
    for device in &devices {
        match device {
            Some(name) if !args.on.is_empty() => match answers(client, name).await {
                Ok(()) => reached.push(device.clone()),
                Err(why) => lost.push(Lost {
                    device: name.clone(),
                    why,
                    ran: false,
                }),
            },
            _ => reached.push(device.clone()),
        }
    }
    if args.axes.iter().any(|(axis, _)| *axis == NETWORK) {
        let mut shaped = Vec::new();
        for device in reached {
            let mut params = json!({"profile": "full"});
            if let Some(d) = &device {
                params["device"] = json!(d);
            }
            let Err(f) = client.call("network", params).await else {
                shaped.push(device);
                continue;
            };
            let why = format!(
                "--network shapes an Android emulator's network, and {} said: {}",
                device.as_deref().unwrap_or("the device"),
                f.message()
            );
            match device.filter(|_| !args.on.is_empty()) {
                Some(name) => lost.push(Lost {
                    device: name,
                    why,
                    ran: false,
                }),
                None => return Err(Failure::Local(format!("no run started: {why}"))),
            }
        }
        reached = shaped;
    }
    let out = args.out.clone().unwrap_or_else(|| {
        let kind = if args.personas.is_empty() {
            "matrix"
        } else {
            "personas"
        };
        PathBuf::from(format!(
            "{kind}-{}",
            steps.file_stem().and_then(|s| s.to_str()).unwrap_or("run")
        ))
    });
    std::fs::create_dir_all(&out)
        .map_err(|e| Failure::Local(format!("cannot create {}: {e}", out.display())))?;
    let args = std::sync::Arc::new(args);
    let queue = std::sync::Arc::new(Queue::new(all.iter().cloned()));
    let session = client.session().to_string();
    let done = Done::default();
    let mut set = tokio::task::JoinSet::new();
    let mut names = std::collections::HashMap::new();
    for device in reached {
        let (args, out, session) = (args.clone(), out.clone(), session.clone());
        let name = device.clone().unwrap_or_else(|| "the device".into());
        let task = set.spawn(work(
            session,
            device,
            args,
            queue.clone(),
            out,
            done.clone(),
        ));
        names.insert(task.id(), name);
    }
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(gone) => lost.extend(gone),
            Err(e) => lost.push(Lost {
                device: names.remove(&e.id()).unwrap_or_else(|| "a device".into()),
                why: format!("its runs stopped: {e}"),
                ran: true,
            }),
        }
    }
    let mut results = std::mem::take(&mut *done.lock().unwrap_or_else(|e| e.into_inner()));
    for cell in &all {
        if !results.iter().any(|(_, o)| o.cell.id == cell.id) {
            results.push((
                None,
                Outcome {
                    cell: cell.clone(),
                    failed: Some("no device ran it".into()),
                    shot: None,
                    seen: Vec::new(),
                },
            ));
        }
    }
    if args.axes.is_empty() {
        results.sort_by_key(|(_, o)| all.iter().position(|c| c.id == o.cell.id));
    } else {
        results.sort_by(|a, b| a.1.cell.id.cmp(&b.1.cell.id));
    }
    if !args.personas.is_empty() {
        let _ = std::fs::remove_dir(&out);
    }
    let said = report(&args, &all, &devices, &results, &lost, g.json);
    if !lost.is_empty() || results.iter().any(|(_, o)| o.failed.is_some()) {
        return Err(Failure::Report(said));
    }
    Ok(said)
}

/// What a persona run is refused for, before any step runs (decision D537): a name that is no persona, a blank a
/// persona does not define, and a blank of a step that types a secret, which a persona never fills.
fn check_personas(args: &Args) -> Result<(), Failure> {
    use phonedriver_core::personas::{self, BLANKS};
    if args.personas.is_empty() {
        return Ok(());
    }
    let text = std::fs::read_to_string(&args.file)
        .map_err(|e| Failure::Local(format!("cannot read {}: {e}", args.file.display())))?;
    let steps: Vec<Value> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let given: std::collections::BTreeSet<&str> =
        args.vars.iter().map(|(k, _)| k.as_str()).collect();
    for (i, step) in steps
        .iter()
        .enumerate()
        .flat_map(|(i, step)| crate::scene::each(step).into_iter().map(move |s| (i, s)))
    {
        if !holds_secret(&step["params"]) {
            continue;
        }
        let blanks = crate::variables::names_in(&step["params"]);
        if let Some(blank) = blanks
            .iter()
            .find(|b| !given.contains(b.as_str()) && BLANKS.contains(&b.as_str()))
        {
            return Err(Failure::Local(format!(
                "step {} types a secret and holds {{{{{blank}}}}}: a persona never fills a blank of a secret step. Give it with `--var {blank}=VALUE`",
                i + 1
            )));
        }
    }
    for name in &args.personas {
        let Some(p) = personas::get(name) else {
            return Err(Failure::Local(format!(
                "`{name}` is not a persona; the personas are {}",
                personas::names()
            )));
        };
        let mut values: std::collections::BTreeMap<String, String> = p.vars().into_iter().collect();
        values.extend(args.vars.iter().cloned());
        if let Err(missing) = crate::variables::fill(&steps, 1, &values) {
            let names: Vec<String> = missing
                .iter()
                .map(|b| format!("{{{{{}}}}}", b.name))
                .collect();
            return Err(Failure::Local(format!(
                "persona `{name}` does not give {}: add `--var NAME=VALUE`. A persona gives {}",
                names.join(", "),
                BLANKS
                    .iter()
                    .map(|b| format!("{{{{{b}}}}}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
    }
    Ok(())
}

pub(crate) fn holds_secret(v: &Value) -> bool {
    match v {
        Value::Object(o) => {
            o.get("secret").and_then(Value::as_bool) == Some(true)
                || o.contains_key("secret_env")
                || o.values().any(holds_secret)
        }
        Value::Array(a) => a.iter().any(holds_secret),
        _ => false,
    }
}

struct Finding {
    kind: &'static str,
    step: usize,
    key: String,
    what: String,
    cells: Vec<String>,
    /// The ratio of a contrast finding on a stock iOS control (D746).
    stock_ratio: Option<f32>,
}

fn findings(args: &Args, results: &[(Option<String>, Outcome)]) -> Vec<Finding> {
    let mut out: Vec<Finding> = Vec::new();
    let mut add = |kind: &'static str, step: usize, key: String, what: String, cell: &str| match out
        .iter_mut()
        .find(|f| f.kind == kind && f.step == step && f.key == key)
    {
        Some(f) => f.cells.push(cell.to_string()),
        None => out.push(Finding {
            kind,
            step,
            key,
            what,
            cells: vec![cell.to_string()],
            stock_ratio: None,
        }),
    };
    for (_, o) in results {
        for s in &o.seen {
            for (kind, line) in &s.drawn {
                add(kind, s.step, line.clone(), line.clone(), &o.cell.id);
            }
            if let Some(why) = &s.unchecked {
                add(
                    LAYOUT_UNCHECKED,
                    s.step,
                    why.clone(),
                    why.clone(),
                    &o.cell.id,
                );
            }
            for c in &s.clipped {
                add(
                    "clipped",
                    s.step,
                    c.label.clone(),
                    format!("\"{}\" shows \"{}\"", c.label, c.shows),
                    &o.cell.id,
                );
            }
        }
    }
    let mut stock: Vec<Finding> = Vec::new();
    for (_, o) in results {
        for s in &o.seen {
            for (line, ratio) in &s.stock {
                match stock
                    .iter_mut()
                    .find(|f| f.step == s.step && &f.key == line)
                {
                    Some(f) => f.cells.push(o.cell.id.clone()),
                    None => stock.push(Finding {
                        kind: "contrast",
                        step: s.step,
                        key: line.clone(),
                        what: line.clone(),
                        cells: vec![o.cell.id.clone()],
                        stock_ratio: Some(*ratio),
                    }),
                }
            }
        }
    }
    let base = args
        .axes
        .iter()
        .find(|(k, _)| *k == "locale")
        .and_then(|(_, v)| v.first().cloned());
    if let Some(base) = base {
        for (_, o) in results {
            let Some(locale) = &o.cell.locale else {
                continue;
            };
            if l10n::same_language(locale, &base) {
                continue;
            }
            for s in &o.seen {
                let base_texts: Vec<String> = results
                    .iter()
                    .filter(|(_, b)| b.cell.locale.as_deref() == Some(base.as_str()))
                    .flat_map(|(_, b)| b.seen.iter().filter(|x| x.step == s.step))
                    .flat_map(|x| x.texts.clone())
                    .collect();
                for text in l10n::untranslated(&base_texts, &s.texts, &args.keep) {
                    add(
                        "untranslated",
                        s.step,
                        text.clone(),
                        format!("\"{text}\" is as in {base}"),
                        &o.cell.id,
                    );
                }
            }
        }
    }
    out.extend(stock);
    out
}

fn some(cells: &[String]) -> String {
    let mut shown: Vec<&str> = cells.iter().take(3).map(String::as_str).collect();
    if cells.len() > 3 {
        shown.push("...");
    }
    format!("{} of the runs: {}", cells.len(), shown.join("; "))
}

fn report(
    args: &Args,
    all: &[Cell],
    devices: &[Option<String>],
    results: &[(Option<String>, Outcome)],
    lost: &[Lost],
    json_out: bool,
) -> String {
    let failed: Vec<&(Option<String>, Outcome)> =
        results.iter().filter(|(_, o)| o.failed.is_some()).collect();
    let mut found = findings(args, results);
    let folded: Vec<f32> = if args.all || json_out {
        Vec::new()
    } else {
        found.iter().filter_map(|f| f.stock_ratio).collect()
    };
    if !folded.is_empty() {
        found.retain(|f| f.stock_ratio.is_none());
    }
    let mut shape: Vec<String> = args
        .axes
        .iter()
        .map(|(k, v)| format!("{} {k}", v.len()))
        .collect();
    if !args.personas.is_empty() {
        shape.push(plural(args.personas.len() as u64, "persona"));
    }
    let shape = shape.join(" x ");
    let on = if devices.len() > 1 {
        format!(" on {}", plural(devices.len() as u64, "device"))
    } else {
        String::new()
    };
    let clipped = found.iter().filter(|f| f.kind == "clipped").count();
    let untranslated = found.iter().filter(|f| f.kind == "untranslated").count();
    let mut head = format!(
        "{} {} · {shape} = {}{on} · {} passed, {} failed",
        if args.axes.is_empty() {
            "replay"
        } else {
            "matrix"
        },
        args.file.display(),
        plural(all.len() as u64, "run"),
        all.len() - failed.len(),
        failed.len()
    );
    if args.text {
        head.push_str(&format!(
            " · {clipped} clipped, {untranslated} untranslated"
        ));
    }
    if args.layout {
        let drawn = found
            .iter()
            .filter(|f| DRAWN.contains(&f.kind) && (args.all || f.stock_ratio.is_none()))
            .count();
        head.push_str(&format!(" · {}", plural(drawn as u64, "layout finding")));
        let mut steps: Vec<usize> = found
            .iter()
            .filter(|f| f.kind == LAYOUT_UNCHECKED)
            .map(|f| f.step)
            .collect();
        steps.sort_unstable();
        steps.dedup();
        if !steps.is_empty() {
            head.push_str(&format!(
                ", {} not checked",
                plural(steps.len() as u64, "step")
            ));
        }
    }
    if json_out {
        return json!({
            "devices_failed": lost.iter().map(|l| json!({"device": l.device, "why": l.why})).collect::<Vec<_>>(),
            "runs": all.len(),
            "failed": failed.iter().map(|(d, o)| json!({"run": o.cell.id, "device": d, "why": o.failed, "screenshot": o.shot})).collect::<Vec<_>>(),
            "findings": found.iter().map(|f| {
                let mut one = json!({"kind": f.kind, "step": f.step, "what": f.what, "runs": f.cells});
                if let Some(ratio) = f.stock_ratio {
                    one["stock_ratio"] = json!((f64::from(ratio) * 10.0).round() / 10.0);
                }
                one
            }).collect::<Vec<_>>(),
        })
        .to_string();
    }
    let mut lines = vec![head];
    lines.extend(lost.iter().map(Lost::line));
    if args.axes.is_empty() {
        for (_, o) in results.iter().filter(|(_, o)| o.failed.is_none()) {
            lines.push(format!("ok {}", o.cell.id));
        }
    }
    for (d, o) in &failed {
        let dev = d.as_deref().map(|d| format!(" on {d}")).unwrap_or_default();
        let shot = o
            .shot
            .as_deref()
            .map(|s| format!(" · {s}"))
            .unwrap_or_default();
        let why = o.failed.as_deref().unwrap_or_default();
        let next = match why.ends_with(crate::commands::ANOTHER_BUILD) {
            true => "; install that build again, or save the steps on this one",
            false => "",
        };
        lines.push(format!("failed {}{dev}: {why}{next}{shot}", o.cell.id));
    }
    for f in &found {
        let kind = if f.kind == LAYOUT_UNCHECKED {
            "layout not checked"
        } else {
            f.kind
        };
        lines.push(format!(
            "{} at step {}: {} · {}",
            kind,
            f.step,
            f.what,
            some(&f.cells)
        ));
    }
    lines.extend(phonedriver_core::layout::stock_line(&folded));
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_runs_are_every_combination_in_the_order_the_lists_were_given() {
        let axes: Axes = vec![
            ("locale", vec!["en-US".into(), "de-DE".into()]),
            ("theme", vec!["light".into(), "dark".into()]),
            ("font", vec!["1".into(), "1.3".into()]),
        ];
        let all = cells(&axes, &[]);
        assert_eq!(all.len(), 8);
        assert_eq!(all[0].id, "en-US light 1");
        assert_eq!(all[7].id, "de-DE dark 1.3");
        assert_eq!(all[3].locale.as_deref(), Some("en-US"));
    }

    #[test]
    fn the_size_called_default_pins_no_size() {
        let axes: Axes = vec![("size", vec!["default".into(), "720x1280@320".into()])];
        let base = vec![("size".to_string(), "1080x1920@420".to_string())];
        let all = cells(&axes, &base);
        assert_eq!(all[0].id, "default");
        assert!(all[0].pairs.is_empty(), "{:?}", all[0].pairs);
        assert_eq!(
            all[1].pairs,
            [("size".to_string(), "720x1280@320".to_string())]
        );
    }

    #[test]
    fn a_run_keeps_the_pairs_of_the_env_file_the_lists_do_not_vary() {
        let axes: Axes = vec![("theme", vec!["dark".into()])];
        let base = vec![
            ("theme".to_string(), "light".to_string()),
            ("clock".to_string(), "24".to_string()),
        ];
        let all = cells(&axes, &base);
        assert_eq!(
            all[0].pairs,
            [
                ("clock".to_string(), "24".to_string()),
                ("theme".to_string(), "dark".to_string())
            ]
        );
    }

    fn steps(name: &str, lines: &[&str]) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "phonedriver-persona-{}-{name}.steps",
            std::process::id()
        ));
        std::fs::write(&path, lines.join("\n")).unwrap();
        path
    }

    fn persona_args(file: PathBuf, personas: &[&str], vars: &[(&str, &str)]) -> Args {
        Args {
            file,
            axes: Vec::new(),
            on: Vec::new(),
            text: false,
            keep: Vec::new(),
            out: None,
            vars: vars
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            personas: personas.iter().map(|p| p.to_string()).collect(),
            layout: false,
            all: false,
        }
    }

    const TYPE_EMAIL: &str =
        r#"{"method":"act","params":{"action":{"kind":"type","text":"{{email}}"}}}"#;

    #[test]
    fn set_with_persona_and_persona_blank_is_not_treated_as_a_secret_step() {
        let step = steps(
            "set_persona",
            &[
                r#"{"method":"act","params":{"action":{"kind":"set","persona":"leap-day","fields":[{"target":"Email","value":"{{email}}"}]}}}"#,
            ],
        );
        assert!(check_personas(&persona_args(step, &["leap-day"], &[])).is_ok());
    }

    #[test]
    fn a_persona_is_a_run_that_pins_nothing() {
        let axes: Axes = vec![("persona", vec!["leap-day".into(), "rtl-arabic".into()])];
        let all = cells(&axes, &[]);
        assert_eq!(all.len(), 2);
        assert_eq!(all[1].persona.as_deref(), Some("rtl-arabic"));
        assert!(all[1].pairs.is_empty());
    }

    #[test]
    fn a_persona_run_is_refused_before_any_step_for_what_it_cannot_fill() {
        let ok = steps("ok", &[TYPE_EMAIL]);
        assert!(
            check_personas(&persona_args(ok.clone(), &["leap-day", "rtl-arabic"], &[])).is_ok()
        );
        let why = check_personas(&persona_args(ok.clone(), &["nobody"], &[]))
            .unwrap_err()
            .message();
        assert!(
            why.contains("`nobody` is not a persona") && why.contains("edge-unicode"),
            "{why}"
        );
        let blank = steps(
            "blank",
            &[r#"{"method":"act","params":{"action":{"kind":"type","text":"{{promo}}"}}}"#],
        );
        let why = check_personas(&persona_args(blank.clone(), &["leap-day"], &[]))
            .unwrap_err()
            .message();
        assert!(
            why.contains("persona `leap-day` does not give {{promo}}"),
            "{why}"
        );
        assert!(check_personas(&persona_args(blank, &["leap-day"], &[("promo", "X")])).is_ok());
        let secret = steps(
            "secret",
            &[
                r#"{"method":"act","params":{"action":{"kind":"type","secret":true,"secret_env":"PHONEDRIVER_SECRET_1","into":{"text":"{{email}}"}}}}"#,
            ],
        );
        let why = check_personas(&persona_args(secret.clone(), &["leap-day"], &[]))
            .unwrap_err()
            .message();
        assert!(
            why.contains("never fills a blank of a secret step"),
            "{why}"
        );
        assert!(
            check_personas(&persona_args(secret, &["leap-day"], &[("email", "a@b.c")])).is_ok()
        );
    }

    #[test]
    fn contrast_on_stock_ios_controls_is_counted_once_under_the_runs_findings() {
        let run = |id: &str| {
            let seen = Seen {
                step: 1,
                texts: Vec::new(),
                clipped: Vec::new(),
                drawn: vec![("contrast", "text \"Offer\": contrast 1.9:1".to_string())],
                stock: vec![
                    ("button \"Show alert\": contrast 3.4:1".to_string(), 3.4),
                    ("button \"Library\": contrast 3.2:1".to_string(), 3.2),
                ],
                unchecked: None,
            };
            let cell = Cell {
                id: id.to_string(),
                pairs: Vec::new(),
                locale: None,
                persona: None,
                network: None,
            };
            let outcome = Outcome {
                cell,
                failed: None,
                shot: None,
                seen: vec![seen],
            };
            (None, outcome)
        };
        let results = [run("light"), run("dark")];
        let cells: Vec<Cell> = results.iter().map(|(_, o)| o.cell.clone()).collect();
        let mut args = persona_args(PathBuf::from("a.steps"), &[], &[]);
        args.axes = vec![("theme", vec!["light".into(), "dark".into()])];
        args.layout = true;
        let said = report(&args, &cells, &[None], &results, &[], false);
        assert!(
            said.contains(" 1 layout finding\n")
                && said.ends_with(
                    "\n+ 2 contrast findings on iOS buttons and bars, lowest 3.2:1 (iOS's own tints are under AA): --all lists them"
                )
                && !said.contains("Show alert"),
            "{said}"
        );
        args.all = true;
        let said = report(&args, &cells, &[None], &results, &[], false);
        assert!(
            said.contains(" 3 layout findings\n")
                && said.find("Offer").unwrap() < said.find("Show alert").unwrap()
                && !said.contains("--all"),
            "{said}"
        );
    }

    #[test]
    fn a_run_refused_for_another_build_says_what_to_do_about_it() {
        let cell = Cell {
            id: "dark".to_string(),
            pairs: Vec::new(),
            locale: None,
            persona: None,
            network: None,
        };
        let outcome = Outcome {
            cell: cell.clone(),
            failed: Some(
                "a.steps was saved on dev.x 1 (1), and 2 (1) is installed: its screens may differ"
                    .into(),
            ),
            shot: None,
            seen: Vec::new(),
        };
        let mut args = persona_args(PathBuf::from("a.steps"), &[], &[]);
        args.axes = vec![("theme", vec!["dark".into()])];
        let said = report(&args, &[cell], &[None], &[(None, outcome)], &[], false);
        assert!(
            said.contains(
                "its screens may differ; install that build again, or save the steps on this one"
            ),
            "{said}"
        );
    }

    #[test]
    fn a_name_for_a_file_has_nothing_a_folder_would_not_take() {
        assert_eq!(slug("de-DE dark 1.3"), "de-DE-dark-1.3");
    }
}
