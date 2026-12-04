//! `diff-builds` (decisions D607 to D614): one saved run on an old and a new build of an app, in turns on one
//! device or on several at once (decisions D1132 and D1133), and what differed between them: what each screen says,
//! its pixels, the time each step took to settle, the app's memory at the end and the audit's findings.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine;
use phonedriver_core::builds::{self, Item, Wording};
use phonedriver_core::contrast::Pixels;
use phonedriver_core::device::png_size;
use phonedriver_core::geometry::Rect;
use phonedriver_core::render::plural;
use serde_json::{Value, json};

use crate::client::{Client, Failure};
use crate::commands::{Replay, decode, masked, of_a_host, put_back_after_a_run};
use crate::compare::Picture;
use crate::fanout::{self, Listed, Worker};
use crate::wire::{Observation, ScreenshotResult};

pub struct Args {
    pub file: PathBuf,
    pub old: PathBuf,
    pub new: PathBuf,
    pub runs: u32,
    pub on: Vec<String>,
    pub out: Option<PathBuf>,
    pub vars: Vec<(String, String)>,
}

/// The screen after one step of one run.
#[derive(Debug, Clone, Default)]
pub struct Look {
    pub step: usize,
    pub settle_ms: Option<u32>,
    /// When the screen last drew after the step's action.
    pub drawn_ms: Option<u32>,
    /// The longest the app's UI thread held up a frame in the step's action, on the device's own clock.
    pub stall_ms: Option<u32>,
    pub crashed: Option<String>,
    pub items: Vec<Item>,
    pub findings: Vec<String>,
    pub png: Vec<u8>,
    /// The height of the status bar in the picture's pixels.
    pub bar_px: f32,
}

/// How long after a step the screen is read.
const FADE: std::time::Duration = std::time::Duration::from_millis(400);

/// What a replay of `diff-builds` reads after each step.
#[derive(Debug, Default)]
pub struct Watch(Mutex<Vec<Look>>);

impl Watch {
    pub async fn look(
        &self,
        client: &mut Client,
        with: &(dyn Fn(Value) -> Value + Sync),
        step: usize,
        (settle_ms, drawn_ms, stall_ms): (Option<u32>, Option<u32>, Option<u32>),
        crashed: Option<String>,
    ) {
        let mut look = Look {
            step,
            settle_ms,
            drawn_ms,
            stall_ms,
            crashed,
            ..Look::default()
        };
        // Seen on the iOS 26.5 Simulator: a pressed button was still fading back when its step had settled, and was
        // boxed as a difference in the build that redrew later.
        tokio::time::sleep(FADE).await;
        let shot = client
            .call("screenshot", with(json!({"marks": false, "inline": true})))
            .await
            .ok()
            .and_then(|r| decode::<ScreenshotResult>(&r).ok());
        let (mut bar_points, mut per_point) = (0.0, 1.0);
        if let Some(shot) = shot {
            per_point = shot.scale.max(1.0);
            look.bar_px = shot.status_bar.unwrap_or(0) as f32;
            bar_points = look.bar_px / per_point;
            look.png = shot
                .data_b64
                .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
                .unwrap_or_default();
        }
        let snapshot = client
            .call("snapshot", with(json!({"elements": true, "audit": true})))
            .await
            .ok()
            .and_then(|r| decode::<Observation>(&r).ok());
        if let Some(seen) = snapshot {
            let elements = seen.elements.as_deref().unwrap_or_default();
            look.items = builds::items(elements, bar_points);
            look.findings = builds::findings(&seen.text);
            if let Ok((w, h, rgb)) = phonedriver_video::marks::rgb(&look.png) {
                let pixels = Pixels {
                    w,
                    h,
                    rgb,
                    per_point,
                };
                look.findings
                    .extend(builds::faint(elements, &pixels, bar_points));
            }
        }
        self.0.lock().unwrap_or_else(|e| e.into_inner()).push(look);
    }

    fn taken(self) -> Vec<Look> {
        self.0.into_inner().unwrap_or_else(|e| e.into_inner())
    }
}

/// One run of the flow on one build.
#[derive(Debug, Clone, Default)]
pub struct Run {
    pub looks: Vec<Look>,
    /// Why the flow stopped, when it did.
    pub stopped: Option<String>,
    pub memory_kb: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Difference {
    /// The step after which it was seen; `None` for what is read once a run.
    pub step: Option<usize>,
    pub kind: &'static str,
    pub what: String,
    /// The regions of the old picture that differ, for the report.
    pub regions: Vec<Rect>,
}

fn said(change: &Wording) -> String {
    match change {
        Wording::Changed { role, from, to } => {
            format!("{role} \"{from}\" now reads \"{to}\"")
        }
        Wording::Added { role, text } => format!("new: {role} \"{text}\""),
        Wording::Gone { role, text } => format!("gone: {role} \"{text}\""),
    }
}

/// The lines that every pair of runs gives: what one pair alone shows is the screen's own doing.
fn in_every(pairs: Vec<Vec<String>>) -> Vec<String> {
    let mut pairs = pairs.into_iter();
    let mut kept = pairs.next().unwrap_or_default();
    for mut other in pairs {
        kept.retain(|line| match other.iter().position(|o| o == line) {
            Some(at) => {
                other.swap_remove(at);
                true
            }
            None => false,
        });
    }
    kept
}

fn at(run: &Run, step: usize) -> Option<&Look> {
    run.looks.iter().find(|l| l.step == step)
}

/// How high, in points, the system's navigation bar or home indicator is at the most.
const BOTTOM_BAR: f32 = 48.0;

/// The regions in which two pictures of one step differ, without the status bar's and without what the system draws
/// at the bottom where no element is.
fn moved(a: &Picture, b: &Picture, bar: f32, items: &[&Item]) -> Vec<Rect> {
    if (a.width, a.height) != (b.width, b.height) {
        return Vec::new();
    }
    // A picture of a screen is one pixel to the point.
    let bottom = a.height as f32 - BOTTOM_BAR;
    let the_systems = |r: &Rect| r.y >= bottom && !items.iter().any(|i| i.at.clip(*r).is_some());
    crate::compare::regions(a, b)
        .0
        .into_iter()
        .filter(|r| r.y + r.h > bar && !the_systems(r))
        .collect()
}

/// A run's picture shows another screen when the places where it differs strongly cover this share of the picture.
const ANOTHER_SCREEN: f32 = 0.05;

/// The runs of one build whose pictures of a step show another screen than each other.
enum Strays {
    None,
    One(usize),
    NoOneRun,
}

fn strays(pictures: &[Option<Picture>], bar: f32, items: &[&Item]) -> Strays {
    let seen: Vec<(usize, &Picture)> = pictures
        .iter()
        .enumerate()
        .filter_map(|(i, p)| Some((i, p.as_ref()?)))
        .collect();
    let mut apart = Vec::new();
    for (n, (i, a)) in seen.iter().enumerate() {
        for (j, b) in &seen[n + 1..] {
            let strong = crate::compare::heavy(a, b, &moved(a, b, bar, items));
            let covered: f32 = strong.iter().map(|r| r.w * r.h).sum();
            if covered >= ANOTHER_SCREEN * (a.width * a.height) as f32 {
                apart.push((*i, *j));
            }
        }
    }
    if apart.is_empty() {
        return Strays::None;
    }
    let others = seen.len() - 1;
    seen.iter()
        .map(|(i, _)| *i)
        .find(|k| {
            others >= 2 && apart.len() == others && apart.iter().all(|(i, j)| i == k || j == k)
        })
        .map_or(Strays::NoOneRun, Strays::One)
}

/// The two builds' pictures of one step, and what the report says about those it could not use.
struct Taken<'a> {
    before: Vec<Option<Picture>>,
    after: Vec<Option<Picture>>,
    bar: f32,
    items: Vec<&'a Item>,
    said: Vec<String>,
}

impl<'a> Taken<'a> {
    /// Leaves out a run whose picture shows another screen than the other runs of its build, which agree.
    fn of(old: &'a [Run], new: &'a [Run], step: usize) -> Self {
        let pictures = |runs: &[Run]| {
            runs.iter()
                .map(|r| at(r, step).and_then(|l| crate::compare::decode(&l.png).ok()))
                .collect::<Vec<_>>()
        };
        let bar = old
            .first()
            .and_then(|r| at(r, step))
            .map_or(0.0, |l| l.bar_px);
        let items: Vec<&Item> = old
            .iter()
            .chain(new)
            .filter_map(|r| at(r, step))
            .flat_map(|l| &l.items)
            .collect();
        let (mut before, mut after) = (pictures(old), pictures(new));
        let mut said = Vec::new();
        for (name, runs) in [("old", &mut before), ("new", &mut after)] {
            match strays(runs, bar, &items) {
                Strays::None => {}
                Strays::One(k) => {
                    runs[k] = None;
                    said.push(format!(
                        "run {} of the {name} build showed another screen than its other runs: its picture is left out of the pixel comparison",
                        k + 1
                    ));
                }
                Strays::NoOneRun => said.push(format!(
                    "the runs of the {name} build showed different screens: pixels are not counted where they differ"
                )),
            }
        }
        Taken {
            before,
            after,
            bar,
            items,
            said,
        }
    }

    /// The first run of which both builds' pictures are compared.
    fn shown(&self) -> usize {
        self.before
            .iter()
            .zip(&self.after)
            .position(|(a, b)| a.is_some() && b.is_some())
            .unwrap_or(0)
    }
}

/// The regions that differ after `step` in every pair of runs, with the share of the screen they cover. A region
/// where two runs of one build differ is left out; where the builds differ strongly, only a strong difference within a
/// build counts.
fn pixels(old: &[Run], new: &[Run], step: usize) -> Option<(String, Vec<Rect>)> {
    let taken = Taken::of(old, new, step);
    let moved = |a: &Picture, b: &Picture| moved(a, b, taken.bar, &taken.items);
    let (mut within, mut strongly_within) = (Vec::new(), Vec::new());
    for runs in [&taken.before, &taken.after] {
        let mut runs = runs.iter().flatten();
        if let Some(first) = runs.next() {
            for other in runs {
                let moved = moved(first, other);
                strongly_within.extend(crate::compare::heavy(first, other, &moved));
                within.extend(moved);
            }
        }
    }
    let mut kept: Option<(Vec<Rect>, f32)> = None;
    for (a, b) in taken.before.iter().zip(&taken.after) {
        let (Some(a), Some(b)) = (a, b) else {
            continue;
        };
        if (a.width, a.height) != (b.width, b.height) {
            return Some((
                format!(
                    "the screens are {}x{} and {}x{} pixels",
                    a.width, a.height, b.width, b.height
                ),
                Vec::new(),
            ));
        }
        let (strong, faint): (Vec<Rect>, Vec<Rect>) = {
            let across = moved(a, b);
            let strong = crate::compare::heavy(a, b, &across);
            across.into_iter().partition(|r| strong.contains(r))
        };
        let mut lasting = builds::lasting(&strong, &strongly_within);
        lasting.extend(builds::lasting(&faint, &within));
        if lasting.is_empty() {
            return None;
        }
        let share = lasting.iter().map(|r| r.w * r.h).sum::<f32>() / (a.width * a.height) as f32;
        kept.get_or_insert((lasting, share));
    }
    let (regions, share) = kept?;
    let n = regions.len() as u64;
    Some((
        format!(
            "{} of the screen {} ({:.1}% of it)",
            plural(n, "region"),
            if n == 1 { "differs" } else { "differ" },
            share * 100.0
        ),
        regions,
    ))
}

/// A time of step `step`'s action in each run that reached it.
fn times(runs: &[Run], step: usize, which: fn(&Look) -> Option<u32>) -> Vec<u32> {
    runs.iter()
        .filter_map(|r| at(r, step).and_then(which))
        .collect()
}

fn settled(runs: &[Run], step: usize) -> Vec<u32> {
    times(runs, step, |l| l.settle_ms)
}

fn drawn(runs: &[Run], step: usize) -> Vec<u32> {
    times(runs, step, |l| l.drawn_ms)
}

fn stalled(runs: &[Run], step: usize) -> Vec<u32> {
    times(runs, step, |l| l.stall_ms)
}

/// The device's own clock read this step often enough in both builds to judge how long its UI thread was held up.
fn on_the_devices_clock(old: &[Run], new: &[Run], step: usize) -> bool {
    stalled(old, step).len() > 1 && stalled(new, step).len() > 1
}

/// A slowdown as seen from outside the app: when its screen last drew, else when it settled.
fn seen_slower(old: &[Run], new: &[Run], step: usize) -> Option<String> {
    builds::slower(&drawn(old, step), &drawn(new, step))
        .map(|(a, b)| format!("last drew {a} → {b} ms after the action"))
        .or_else(|| {
            builds::slower(&settled(old, step), &settled(new, step))
                .map(|(a, b)| format!("settled in {a} → {b} ms"))
        })
}

fn memories(runs: &[Run]) -> Vec<u64> {
    runs.iter().filter_map(|r| r.memory_kb).collect()
}

/// The last step any run reached.
fn reached(old: &[Run], new: &[Run], steps: &[String]) -> usize {
    old.iter()
        .chain(new)
        .flat_map(|r| r.looks.iter().map(|l| l.step))
        .max()
        .unwrap_or(0)
        .min(steps.len())
}

/// What the report says beside the differences, a step and a line each: pictures that could not be compared, and
/// times seen from outside that the device's own clock does not bear out.
pub fn notes(old: &[Run], new: &[Run], steps: &[String]) -> Vec<(usize, String)> {
    (1..=reached(old, new, steps))
        .flat_map(|step| {
            let mut said = Taken::of(old, new, step).said;
            if on_the_devices_clock(old, new, step)
                && builds::held_longer(&stalled(old, step), &stalled(new, step)).is_none()
                && let Some(seen) = seen_slower(old, new, step)
            {
                said.push(format!(
                    "seen from outside the emulator it {seen}, but its UI thread was not held up longer: not counted"
                ));
            }
            said.into_iter().map(move |s| (step, s))
        })
        .collect()
}

/// What differs between the runs of the two builds, in the order of the steps. The runs are paired in the order they
/// were made, and what a screen says or what the audit finds counts only when every pair says it.
pub fn differences(old: &[Run], new: &[Run], steps: &[String]) -> Vec<Difference> {
    let last = reached(old, new, steps);
    let mut found: Vec<Difference> = Vec::new();
    let add = |found: &mut Vec<Difference>, step, kind, what: String, regions| {
        let told = matches!(kind, "text" | "a11y")
            && found.iter().any(|d| d.kind == kind && d.what == what);
        if !told {
            found.push(Difference {
                step,
                kind,
                what,
                regions,
            });
        }
    };
    for step in 1..=last {
        let both: Vec<(&Look, &Look)> = old
            .iter()
            .zip(new)
            .filter_map(|(a, b)| Some((at(a, step)?, at(b, step)?)))
            .collect();
        if both.is_empty() {
            continue;
        }
        let words = in_every(
            both.iter()
                .map(|(a, b)| {
                    builds::wording(&a.items, &b.items)
                        .iter()
                        .map(said)
                        .collect()
                })
                .collect(),
        );
        for what in words {
            add(&mut found, Some(step), "text", what, Vec::new());
        }
        if let Some((what, regions)) = pixels(old, new, step) {
            add(&mut found, Some(step), "pixels", what, regions);
        }
        // Observed on a loaded API 37 emulator: identical launch code last drew 358 ms apart as seen from outside.
        let slowed = if on_the_devices_clock(old, new, step) {
            builds::held_longer(&stalled(old, step), &stalled(new, step))
                .map(|(a, b)| format!("the UI thread was held up {a} → {b} ms"))
        } else {
            seen_slower(old, new, step)
        };
        if let Some(what) = slowed {
            let what = format!("{what} (median of {})", both.len());
            add(&mut found, Some(step), "slower", what, Vec::new());
        }
        let audit = |gained: bool| {
            in_every(
                both.iter()
                    .map(|(a, b)| {
                        let (more, less) = builds::more_and_less(&a.findings, &b.findings);
                        let (more, less) = builds::without_renamed(
                            more,
                            less,
                            &builds::wording(&a.items, &b.items),
                        );
                        if gained { more } else { less }
                    })
                    .collect(),
            )
        };
        for line in audit(true) {
            add(
                &mut found,
                Some(step),
                "a11y",
                format!("new finding: {line}"),
                Vec::new(),
            );
        }
        for line in audit(false) {
            add(
                &mut found,
                Some(step),
                "a11y",
                format!("finding gone: {line}"),
                Vec::new(),
            );
        }
        let fell = |side: fn(&(&Look, &Look)) -> Option<String>| {
            let said: Vec<String> = both.iter().filter_map(side).collect();
            (said.len() == both.len()).then(|| said[0].clone())
        };
        let (was, is) = (
            fell(|(a, _)| a.crashed.clone()),
            fell(|(_, b)| b.crashed.clone()),
        );
        match (was, is) {
            (None, Some(what)) => add(
                &mut found,
                Some(step),
                "crash",
                format!("the new build crashed: {what}"),
                Vec::new(),
            ),
            (Some(what), None) => add(
                &mut found,
                Some(step),
                "crash",
                format!("only the old build crashed: {what}"),
                Vec::new(),
            ),
            _ => {}
        }
    }
    if let Some((a, b)) = builds::grew(&memories(old), &memories(new)) {
        let mb = |kb: u64| (kb + 512) / 1024;
        let what = format!("memory at the end: {} → {} MB", mb(a), mb(b));
        add(&mut found, None, "memory", what, Vec::new());
    }
    let stops = |runs: &[Run]| {
        let said: Vec<String> = runs.iter().filter_map(|r| r.stopped.clone()).collect();
        (said.len(), said.into_iter().next().unwrap_or_default())
    };
    let ((a, was), (b, is)) = (stops(old), stops(new));
    let what = match (a, b) {
        (0, 0) => None,
        (0, b) if b == new.len() => Some(format!("the flow stops on the new build only: {is}")),
        (a, 0) if a == old.len() => Some(format!("the flow stops on the old build only: {was}")),
        (a, b) if a == old.len() && b == new.len() => {
            Some(format!("the flow stops on both builds: {is}"))
        }
        (a, b) => Some(format!(
            "the flow stopped in {a} of {} runs of the old build and {b} of {} of the new: {}",
            old.len(),
            new.len(),
            if b > 0 { is } else { was }
        )),
    };
    if let Some(what) = what {
        add(&mut found, None, "flow", what, Vec::new());
    }
    found
}

const NOT_A_PHONE: &str = "diff-builds uninstalls the app and installs a build before every run, so it runs on an Android emulator or an iOS Simulator";

fn refused(why: String) -> Failure {
    Failure::Local(why)
}

/// The app the file's first step launches from nothing.
fn launched(run: &Replay) -> Result<String, Failure> {
    let first = run.steps.first();
    let action = first.map(|s| &s["params"]["action"]);
    match action {
        Some(a) if a["kind"] == "launch" && a["restart"] == true => {
            Ok(a["app"].as_str().unwrap_or_default().to_string())
        }
        _ => Err(refused(format!(
            "{} does not start with `launch <app> --restart`, and every run has to start the app the same way",
            run.file
        ))),
    }
}

struct Build {
    name: &'static str,
    path: PathBuf,
    version: String,
    runs: Vec<Run>,
}

fn both(args: &Args) -> [Build; 2] {
    [("old", &args.old), ("new", &args.new)].map(|(name, path)| Build {
        name,
        path: path.clone(),
        version: String::new(),
        runs: Vec::new(),
    })
}

/// Removes the app, installs `build` and replays the file once, reading each step's screen. With `timed`, each action
/// also reads how long the app's frames waited for its UI thread.
async fn once(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    args: &Args,
    app: &mut String,
    build: &mut Build,
    timed: bool,
) -> Result<(), Failure> {
    let listed = client.call("apps", with(json!({}))).await?;
    let there = listed
        .as_array()
        .is_some_and(|a| a.iter().any(|a| a["id"] == *app || a["name"] == *app));
    if there {
        client
            .call("app", with(json!({"action": "uninstall", "app": app})))
            .await?;
    }
    let path = std::path::absolute(&build.path)
        .map_err(|e| refused(format!("cannot read {}: {e}", build.path.display())))?;
    let installed = client
        .call("app", with(json!({"action": "install", "path": path})))
        .await?;
    let added: Vec<&str> = installed["apps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if let [only] = added.as_slice() {
        if app.contains('.') && app != only {
            return Err(refused(format!(
                "the {} build installed {only}, but {} launches {app}: both builds have to be that app",
                build.name,
                args.file.display()
            )));
        }
        *app = only.to_string();
    }
    let version = client.call("build", with(json!({"app": app}))).await?;
    build.version = version["build"]
        .as_str()
        .unwrap_or("unversioned")
        .to_string();
    let mut replay = Replay::read(&args.file, 1, args.vars.clone())?;
    replay.any_build = true;
    replay.watch = Some(Watch::default());
    let orders: &[&str] = if timed { &["perf"] } else { &[] };
    let act = |action: Value| {
        with(json!({"action": action, "settle": true, "drawn": true, "expect": orders}))
    };
    let played = replay.play(client, &act, with, true).await;
    let stopped = match played {
        Ok(_) => None,
        Err(failure) if !matches!(failure.exit_code(), 1 | 6) => return Err(failure),
        Err(failure) => Some(
            failure
                .message()
                .lines()
                .next()
                .unwrap_or_default()
                .to_string(),
        ),
    };
    let mut run = Run {
        looks: replay.watch.take().map(Watch::taken).unwrap_or_default(),
        stopped,
        memory_kb: None,
    };
    run.memory_kb = client
        .call("memory", with(json!({"app": app})))
        .await
        .ok()
        .and_then(|r| r["kb"].as_u64());
    build.runs.push(run);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn turns(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    args: &Args,
    app: &mut String,
    builds: &mut [Build; 2],
    rounds: &[u32],
    timed: bool,
    failed: &AtomicBool,
) -> Result<(), Failure> {
    for n in rounds {
        for build in builds.iter_mut() {
            if failed.load(Ordering::SeqCst) {
                return Ok(());
            }
            crate::client::doing(format!(
                "run {n} of {}, the {} build",
                args.runs, build.name
            ));
            once(client, with, args, app, build, timed).await?;
        }
    }
    Ok(())
}

fn on_an_emulator(id: &str) -> bool {
    fanout::local(id).starts_with("android:emulator-")
}

fn a_phone(id: &str) -> bool {
    let id = fanout::local(id);
    id.starts_with("ios:")
        || id
            .strip_prefix("android:")
            .is_some_and(|serial| !serial.starts_with("emulator-"))
}

// Observed on the API 37 emulator: with animations on, the renderer holds the UI thread at every frame, and a
// 150 ms sleep in a click handler was lost in it.
async fn hold_still(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
) -> Result<(), Failure> {
    client
        .call(
            "env",
            with(json!({"action": "set", "values": {"animations": "off"}, "scoped": true})),
        )
        .await
        .map(|_| ())
}

struct Made {
    builds: [Build; 2],
    timed: bool,
    lines: Vec<String>,
}

async fn on_one(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    args: &Args,
    app: &mut String,
    id: &str,
) -> Result<Made, Failure> {
    let mut builds = both(args);
    let still = match on_an_emulator(id) {
        false => None,
        true => Some(hold_still(client, with).await),
    };
    let timed = matches!(still, Some(Ok(())));
    let rounds: Vec<u32> = (1..=args.runs).collect();
    let never = AtomicBool::new(false);
    let ran = turns(client, with, args, app, &mut builds, &rounds, timed, &never).await;
    let back = match timed {
        true => Some(put_back_after_a_run(client, with).await),
        false => None,
    };
    if let Err(failure) = ran {
        return Err(match back {
            Some(Ok(line) | Err(line)) => adding(failure, &line),
            None => failure,
        });
    }
    let lines = match (still, back) {
        (Some(Err(why)), _) => vec![format!(
            "note: animations could not be turned off, so how long the UI thread was held up is not judged: {}",
            why.message()
        )],
        (_, Some(Err(left))) => vec![left],
        _ => Vec::new(),
    };
    Ok(Made {
        builds,
        timed,
        lines,
    })
}

/// The devices have to take the same pictures: the runs of one build are compared across them to tell what moves by
/// itself.
async fn alike(main: &mut Client, workers: &mut [Worker]) -> Result<(), Failure> {
    let listed = main.call("devices", json!({})).await?;
    let mut seen: Vec<(String, String)> = Vec::new();
    for worker in workers {
        let os = listed
            .as_array()
            .into_iter()
            .flatten()
            .find(|d| d["id"] == worker.device.id)
            .and_then(|d| d["os"].as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                refused(format!(
                    "{} did not report its OS version, so `--on` cannot verify it is alike",
                    worker.device.id
                ))
            })?
            .to_string();
        let with = worker.with();
        let shot = worker
            .client
            .call("screenshot", with(json!({"inline": true, "pixels": true})))
            .await?;
        let (w, h) = shot["data_b64"]
            .as_str()
            .and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok())
            .and_then(|png| png_size(&png))
            .ok_or_else(|| refused(format!("{} gave no picture", worker.device.id)))?;
        let kind = match worker.device.local().split_once(':') {
            Some((kind, _)) => kind.to_string(),
            None => String::new(),
        };
        seen.push((
            format!("{kind} {os} {w}x{h}"),
            format!("{} is {os} at {w}x{h}", worker.device.id),
        ));
    }
    let Some((first, said)) = seen.first() else {
        return Ok(());
    };
    match seen.iter().find(|(kind, _)| kind != first) {
        Some((_, other)) => Err(refused(format!(
            "diff-builds compares screens across the devices of `--on`, so they have to be alike: {said}, {other}"
        ))),
        None => Ok(()),
    }
}

struct Share {
    worker: Worker,
    builds: [Build; 2],
    ran: Result<(), Failure>,
    left: Option<String>,
}

/// Pair `n` runs whole on device `n - 1` modulo the number of devices, so each comparison of the old build with the
/// new is made on one device, and every device gives both builds the same number of runs.
async fn on_several(
    main: &mut Client,
    args: Arc<Args>,
    app: &str,
    devices: &[Listed],
) -> Result<Made, Failure> {
    let used = devices.len().min(args.runs as usize);
    let mut workers = fanout::open(main, &devices[..used]).await?;
    if let Err(failure) = alike(main, &mut workers).await {
        fanout::release(&mut workers).await;
        return Err(failure);
    }
    let mut lines = Vec::new();
    let mut pinned = Vec::new();
    for worker in &mut workers {
        if !on_an_emulator(&worker.device.id) {
            continue;
        }
        let with = worker.with();
        match hold_still(&mut worker.client, &with).await {
            Ok(()) => pinned.push(worker.device.id.clone()),
            Err(why) => lines.push(format!(
                "note: animations could not be turned off on {}, so how long the UI thread was held up is not judged: {}",
                worker.device.id,
                why.message()
            )),
        }
    }
    let timed = !pinned.is_empty() && pinned.len() == workers.len();
    if !timed {
        for worker in &mut workers {
            if pinned.contains(&worker.device.id) {
                let with = worker.with();
                if let Err(left) = put_back_after_a_run(&mut worker.client, &with).await {
                    lines.push(format!("{}: {left}", worker.device.id));
                }
            }
        }
    }
    let failed = Arc::new(AtomicBool::new(false));
    let count = workers.len();
    let mut set = tokio::task::JoinSet::new();
    for (index, mut worker) in workers.into_iter().enumerate() {
        let (args, failed, mut app) = (args.clone(), failed.clone(), app.to_string());
        let rounds: Vec<u32> = (1..=args.runs)
            .filter(|n| (*n as usize - 1) % count == index)
            .collect();
        set.spawn(async move {
            let with = worker.with();
            let mut builds = both(&args);
            let ran = turns(
                &mut worker.client,
                &with,
                &args,
                &mut app,
                &mut builds,
                &rounds,
                timed,
                &failed,
            )
            .await;
            if ran.is_err() {
                failed.store(true, Ordering::SeqCst);
            }
            let left = match timed {
                true => put_back_after_a_run(&mut worker.client, &with).await.err(),
                false => None,
            };
            worker.release().await;
            let share = Share {
                worker,
                builds,
                ran,
                left,
            };
            (index, share)
        });
    }
    let mut shares = Vec::new();
    let mut stopped = None;
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(share) => shares.push(share),
            Err(e) => {
                failed.store(true, Ordering::SeqCst);
                stopped = Some(refused(format!("a device's run stopped: {e}")));
            }
        }
    }
    shares.sort_by_key(|(index, _)| *index);
    let mut shares: Vec<Share> = shares.into_iter().map(|(_, share)| share).collect();
    let left: Vec<String> = shares
        .iter()
        .filter_map(|s| Some(format!("{}: {}", s.worker.device.id, s.left.as_ref()?)))
        .collect();
    let mut errors = Vec::new();
    for share in &mut shares {
        if let Err(failure) = std::mem::replace(&mut share.ran, Ok(())) {
            errors.push(said_of(&share.worker.device.id, failure));
        }
    }
    if let Some(mut failure) = errors.into_iter().next().or(stopped) {
        if !left.is_empty() {
            failure = adding(failure, &left.join("\n"));
        }
        return Err(failure);
    }
    lines.extend(left);
    let mut builds = both(&args);
    for (b, build) in builds.iter_mut().enumerate() {
        build.version = shares
            .first()
            .map_or_else(String::new, |s| s.builds[b].version.clone());
        let mut each: Vec<_> = shares
            .iter_mut()
            .map(|s| std::mem::take(&mut s.builds[b].runs).into_iter())
            .collect();
        build.runs = (0..args.runs as usize)
            .filter_map(|n| each.get_mut(n % count)?.next())
            .collect();
    }
    Ok(Made {
        builds,
        timed,
        lines,
    })
}

fn said_of(device: &str, failure: Failure) -> Failure {
    match failure {
        Failure::Local(m) => Failure::Local(format!("on {device}: {m}")),
        Failure::Report(m) => Failure::Report(format!("on {device}: {m}")),
        Failure::Rpc(mut e) => {
            e.message = format!("on {device}: {}", e.message);
            Failure::Rpc(e)
        }
    }
}

fn adding(failure: Failure, line: &str) -> Failure {
    match failure {
        Failure::Local(m) => Failure::Local(format!("{m}\n{line}")),
        Failure::Report(m) => Failure::Report(format!("{m}\n{line}")),
        Failure::Rpc(mut e) => {
            e.message = format!("{}\n{line}", e.message);
            Failure::Rpc(e)
        }
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn figure(name: &str, look: Option<&Look>, regions: &[Rect]) -> String {
    let Some(look) = look.filter(|l| !l.png.is_empty()) else {
        return format!("<figure><figcaption>{name}: no picture</figcaption></figure>");
    };
    let boxes: String = crate::compare::decode(&look.png)
        .map(|p| {
            let share = |v: f32, of: usize| 100.0 * v / of as f32;
            regions
                .iter()
                .map(|r| {
                    format!(
                        "<i style=\"left:{:.2}%;top:{:.2}%;width:{:.2}%;height:{:.2}%\"></i>",
                        share(r.x, p.width),
                        share(r.y, p.height),
                        share(r.w, p.width),
                        share(r.h, p.height)
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    format!(
        "<figure><figcaption>{name}</figcaption><div><img src=\"data:image/png;base64,{}\" alt=\"{name}\">{boxes}</div></figure>",
        base64::engine::general_purpose::STANDARD.encode(&look.png)
    )
}

/// The report as Markdown, for a pull request: under a heading for each step with a difference or a note, the
/// step's two screens when `pictured` has its number, then its lines. Words from the app are only ever inside a
/// code block, where they are no mention, link, picture or HTML.
fn markdown(
    head: &[String],
    steps: &[String],
    found: &[Difference],
    notes: &[(usize, String)],
    tail: &[String],
    pictured: &[usize],
) -> String {
    let mut parts = vec![format!("**diff-builds: {}**", head[0]), block(&head[1..])];
    for (i, step) in steps.iter().enumerate() {
        let n = i + 1;
        let mut lines: Vec<String> = found
            .iter()
            .filter(|d| d.step == Some(n))
            .map(|d| d.what.clone())
            .chain(
                notes
                    .iter()
                    .filter(|(at, _)| *at == n)
                    .map(|(_, note)| format!("note: {note}")),
            )
            .collect();
        if lines.is_empty() {
            continue;
        }
        lines.insert(0, step.clone());
        parts.push(format!("#### Step {n}"));
        if pictured.contains(&n) {
            parts.push(format!(
                "![step {n}: old build left, new build right](step-{n}.png)"
            ));
        }
        parts.push(block(&lines));
    }
    let rest: Vec<String> = found
        .iter()
        .filter(|d| d.step.is_none())
        .map(|d| d.what.clone())
        .chain(tail.iter().cloned())
        .collect();
    if !rest.is_empty() {
        parts.push("#### Not of one step".into());
        parts.push(block(&rest));
    }
    parts.join("\n\n") + "\n"
}

/// `lines` in a code block whose fence none of them can close.
fn block(lines: &[String]) -> String {
    let text = lines.join("\n");
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat((longest + 1).max(3));
    format!("{fence}text\n{text}\n{fence}")
}

/// Writes `step-<n>.png` into `dir` for each step with a difference and a picture of both builds, and answers
/// those steps.
fn pictures(
    dir: &Path,
    old: &Build,
    new: &Build,
    found: &[Difference],
) -> std::io::Result<Vec<usize>> {
    let mut written = Vec::new();
    let mut steps: Vec<usize> = found.iter().filter_map(|d| d.step).collect();
    steps.sort_unstable();
    steps.dedup();
    for n in steps {
        let shown = Taken::of(&old.runs, &new.runs, n).shown();
        let look = |runs: &[Run]| runs.get(shown).and_then(|r| at(r, n)).cloned();
        let (Some(a), Some(b)) = (look(&old.runs), look(&new.runs)) else {
            continue;
        };
        let regions: Vec<Rect> = found
            .iter()
            .filter(|d| d.step == Some(n))
            .flat_map(|d| d.regions.clone())
            .collect();
        if let Ok(png) = phonedriver_video::marks::side_by_side(
            &a.png,
            &b.png,
            a.bar_px.round() as u32,
            &regions,
        ) {
            std::fs::write(dir.join(format!("step-{n}.png")), png)?;
            written.push(n);
        }
    }
    Ok(written)
}

/// The report as one page: the two builds' screens side by side after each step, with what differs under them.
fn page(
    summary: &str,
    steps: &[String],
    old: &Build,
    new: &Build,
    found: &[Difference],
    notes: &[(usize, String)],
) -> String {
    let mut body = format!("<h1>diff-builds</h1><pre>{}</pre>", escape(summary));
    for (i, step) in steps.iter().enumerate() {
        let n = i + 1;
        let here: Vec<&Difference> = found.iter().filter(|d| d.step == Some(n)).collect();
        let regions: Vec<Rect> = here.iter().flat_map(|d| d.regions.clone()).collect();
        let noted: String = notes
            .iter()
            .filter(|(step, _)| *step == n)
            .map(|(_, note)| format!("<p>note: {}</p>", escape(note)))
            .collect();
        let shown = Taken::of(&old.runs, &new.runs, n).shown();
        let list: String = if here.is_empty() {
            "<p>no difference</p>".into()
        } else {
            let items: String = here
                .iter()
                .map(|d| format!("<li><b>{}</b> {}</li>", d.kind, escape(&d.what)))
                .collect();
            format!("<ul>{items}</ul>")
        };
        body.push_str(&format!(
            "<h2>step {n} {}</h2><section>{}{}</section>{list}{noted}",
            escape(step),
            figure("old", old.runs.get(shown).and_then(|r| at(r, n)), &regions),
            figure("new", new.runs.get(shown).and_then(|r| at(r, n)), &regions),
        ));
    }
    format!(
        "<!doctype html><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><title>diff-builds</title><style>body{{font:15px system-ui;margin:24px;max-width:900px}}section{{display:flex;gap:16px}}figure{{margin:0;flex:1}}div{{position:relative}}img{{width:100%;display:block;border:1px solid #ccc}}i{{position:absolute;outline:2px solid #d00}}pre{{white-space:pre-wrap}}</style>{body}"
    )
}

pub async fn run(
    client: &mut Client,
    device: &Option<String>,
    args: Args,
) -> Result<String, Failure> {
    let several = args.on.len() > 1;
    let one = args.on.first().or(device.as_ref()).cloned();
    let with = |mut p: Value| {
        if let Some(d) = &one {
            p["device"] = json!(d);
        }
        p
    };
    let flow = Replay::read(&args.file, 1, args.vars.clone())?;
    let mut app = launched(&flow)?;
    for path in [&args.old, &args.new] {
        if !path.exists() {
            return Err(refused(format!(
                "cannot read {}: no such file",
                path.display()
            )));
        }
    }
    if let Some((host, rest)) = args.on.iter().find_map(|d| of_a_host(d)) {
        return Err(refused(format!(
            "`diff-builds` installs builds from this machine's files, so it does not reach a device of the host `{host}`: run it on `{host}` itself, with `{rest}`"
        )));
    }
    let devices: Vec<Listed> = if several {
        fanout::resolve(client, &args.on).await?
    } else {
        let id = client.call("device", with(json!({}))).await?["device"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        vec![Listed {
            name: one.clone().unwrap_or_default(),
            id,
        }]
    };
    if let Some((host, rest)) = devices.iter().find_map(|d| of_a_host(&d.id)) {
        return Err(refused(format!(
            "`diff-builds` installs builds from this machine's files, so it does not reach a device of the host `{host}`: run it on `{host}` itself, with `{rest}`"
        )));
    }
    if let Some(d) = devices.iter().find(|d| a_phone(&d.id)) {
        return Err(refused(format!(
            "{NOT_A_PHONE}; {} is a phone or tablet",
            d.id
        )));
    }
    let mut steps: Vec<String> = flow.steps.iter().map(Replay::describe).collect();
    let args = Arc::new(args);
    let made = match devices.as_slice() {
        [only] => on_one(client, &with, &args, &mut app, &only.id).await?,
        _ => on_several(client, args.clone(), &app, &devices).await?,
    };
    let Made {
        builds,
        timed,
        lines: about_animations,
    } = made;
    let [old, new] = &builds;
    let mut found = differences(&old.runs, &new.runs, &steps);
    let notes = notes(&old.runs, &new.runs, &steps);
    for text in steps
        .iter_mut()
        .chain(found.iter_mut().map(|d| &mut d.what))
    {
        *text = masked(client, text).await?;
    }
    let used = devices.len().min(args.runs as usize);
    let of_each = format!(
        "old {}, new {} · {} of each, {}{}",
        old.version,
        new.version,
        plural(u64::from(args.runs), "run"),
        match several {
            true => format!("in pairs on {}", plural(used as u64, "device")),
            false => "in turns".into(),
        },
        if timed { ", animations off" } else { "" }
    );
    let file = args.file.display();
    let mut lines = vec![if found.is_empty() {
        format!(
            "ok diff-builds {file}: no difference in {} · {of_each}",
            plural(steps.len() as u64, "step")
        )
    } else {
        format!(
            "diff-builds {file}: {} · {of_each}",
            plural(found.len() as u64, "difference")
        )
    }];
    for d in &found {
        lines.push(match d.step {
            Some(n) => format!("step {n} {}: {}", steps[n - 1], d.what),
            None => d.what.clone(),
        });
    }
    for (n, note) in &notes {
        lines.push(format!("note: step {n} {}: {note}", steps[n - 1]));
    }
    let about_the_runs = lines.len();
    lines.extend(about_animations);
    if used < devices.len() {
        lines.push(format!(
            "note: {} of `--on` had no pair to run: `--runs {}`",
            plural((devices.len() - used) as u64, "device"),
            args.runs
        ));
    }
    if args.runs < 2 {
        lines.push("one run of each: times are not judged, and what a screen changes by itself can show as a difference".into());
    }
    let tail = &lines[about_the_runs..];
    let summary = lines.join("\n");
    let mut told = json!({
        "file": args.file,
        "old": old.version,
        "new": new.version,
        "runs": args.runs,
        "steps": steps,
        "settle_ms": (1..=steps.len()).map(|n| json!({"old": settled(&old.runs, n), "new": settled(&new.runs, n)})).collect::<Vec<_>>(),
        "stall_ms": (1..=steps.len()).map(|n| json!({"old": stalled(&old.runs, n), "new": stalled(&new.runs, n)})).collect::<Vec<_>>(),
        "drawn_ms": (1..=steps.len()).map(|n| json!({"old": drawn(&old.runs, n), "new": drawn(&new.runs, n)})).collect::<Vec<_>>(),
        "memory_kb": {"old": memories(&old.runs), "new": memories(&new.runs)},
        "notes": notes.iter().map(|(step, note)| json!({"step": step, "note": note})).collect::<Vec<_>>(),
        "differences": found.iter().map(|d| json!({"step": d.step, "kind": d.kind, "what": d.what})).collect::<Vec<_>>(),
    });
    if several {
        told["devices"] = (0..args.runs as usize)
            .map(|n| json!(devices[n % used].id))
            .collect();
    }
    let dir = args.out.clone().unwrap_or_else(|| {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let name = crate::why::default_name(now);
        PathBuf::from(format!(
            "diff-builds-{}",
            name.trim_start_matches("bug-").trim_end_matches(".html")
        ))
    });
    let page = page(&summary, &steps, old, new, &found, &notes);
    let count = match found.len() {
        0 => format!("no difference in {}", plural(steps.len() as u64, "step")),
        n => plural(n as u64, "difference"),
    };
    std::fs::create_dir_all(&dir)
        .and_then(|()| pictures(&dir, old, new, &found))
        .and_then(|pictured| {
            let head = [count, of_each];
            let said = markdown(&head, &steps, &found, &notes, tail, &pictured);
            std::fs::write(dir.join("summary.md"), said)
        })
        .and_then(|()| std::fs::write(dir.join("report.html"), page))
        .and_then(|()| std::fs::write(dir.join("report.json"), told.to_string()))
        .map_err(|e| refused(format!("cannot write {}: {e}", dir.display())))?;
    let answer = format!(
        "{summary}\nthe new build is left installed\nreport: {}",
        dir.join("report.html").display()
    );
    if found.is_empty() {
        Ok(answer)
    } else {
        Err(Failure::Report(answer))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(text: &str, y: f32) -> Item {
        Item {
            role: "button",
            text: text.into(),
            id: None,
            at: Rect {
                x: 20.0,
                y,
                w: 200.0,
                h: 40.0,
            },
        }
    }

    fn png(dark: Option<(u32, u32)>) -> Vec<u8> {
        shaded(dark.map(|at| (at, 0)))
    }

    fn shaded(block: Option<((u32, u32), u8)>) -> Vec<u8> {
        let (w, h) = (160u32, 320u32);
        let mut rgb = vec![255u8; (w * h * 3) as usize];
        if let Some(((x, y), shade)) = block {
            for dy in 0..32 {
                for dx in 0..64 {
                    let at = (((y + dy) * w + x + dx) * 3) as usize;
                    rgb[at..at + 3].copy_from_slice(&[shade; 3]);
                }
            }
        }
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, w, h);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .and_then(|mut writer| writer.write_image_data(&rgb))
            .unwrap();
        out
    }

    fn look(step: usize, settle: u32, label: &str, clock: &str) -> Look {
        Look {
            step,
            settle_ms: Some(settle),
            items: vec![item(label, 200.0), item(clock, 600.0)],
            png: png(None),
            ..Look::default()
        }
    }

    fn run_of(looks: Vec<Look>, memory_kb: u64) -> Run {
        Run {
            looks,
            stopped: None,
            memory_kb: Some(memory_kb),
        }
    }

    fn steps() -> Vec<String> {
        vec!["launch dev.x".into(), "tap \"Load\"".into()]
    }

    fn lines(found: &[Difference]) -> Vec<(Option<usize>, &str, &str)> {
        found
            .iter()
            .map(|d| (d.step, d.kind, d.what.as_str()))
            .collect()
    }

    #[test]
    fn two_runs_of_one_build_differ_in_nothing_though_a_clock_and_the_timing_moved() {
        let old = [
            run_of(vec![look(1, 300, "Pay", "10:00:01")], 100_000),
            run_of(vec![look(1, 420, "Pay", "10:00:09")], 101_000),
        ];
        let new = [
            run_of(vec![look(1, 410, "Pay", "10:00:05")], 100_500),
            run_of(vec![look(1, 305, "Pay", "10:00:13")], 100_700),
        ];
        assert_eq!(lines(&differences(&old, &new, &steps())), vec![]);
    }

    #[test]
    fn a_changed_label_a_slower_step_and_more_memory_are_each_one_line() {
        let old = [
            run_of(
                vec![look(1, 300, "Pay", "1"), look(2, 310, "Pay", "2")],
                100_000,
            ),
            run_of(
                vec![look(1, 305, "Pay", "3"), look(2, 320, "Pay", "4")],
                101_000,
            ),
        ];
        let new = [
            run_of(
                vec![look(1, 302, "Pay now", "5"), look(2, 465, "Pay now", "6")],
                150_000,
            ),
            run_of(
                vec![look(1, 299, "Pay now", "7"), look(2, 470, "Pay now", "8")],
                151_000,
            ),
        ];
        assert_eq!(
            lines(&differences(&old, &new, &steps())),
            vec![
                (Some(1), "text", "button \"Pay\" now reads \"Pay now\""),
                (Some(2), "slower", "settled in 315 → 467 ms (median of 2)"),
                (None, "memory", "memory at the end: 98 → 147 MB"),
            ]
        );
    }

    #[test]
    fn a_step_that_draws_its_last_change_later_is_slower_though_it_settles_at_the_same_time() {
        let run = |drawn| {
            let mut seen = look(1, 280, "Pay", "1");
            seen.drawn_ms = Some(drawn);
            run_of(vec![seen], 1)
        };
        let old = [run(70), run(95), run(80)];
        let new = [run(233), run(247), run(240)];
        assert_eq!(
            lines(&differences(&old, &new, &steps())),
            vec![(
                Some(1),
                "slower",
                "last drew 80 → 240 ms after the action (median of 3)"
            )]
        );
    }

    #[test]
    fn pixels_that_differ_between_the_builds_and_hold_still_within_each_are_a_difference() {
        let shot = |dark| Look {
            step: 1,
            png: png(dark),
            ..Look::default()
        };
        let same = [
            run_of(vec![shot(None)], 1),
            run_of(vec![shot(Some((8, 200)))], 1),
        ];
        assert_eq!(lines(&differences(&same, &same, &steps())), vec![]);
        let old = [run_of(vec![shot(None)], 1), run_of(vec![shot(None)], 1)];
        let new = [
            run_of(vec![shot(Some((8, 100)))], 1),
            run_of(vec![shot(Some((8, 100)))], 1),
        ];
        let found = differences(&old, &new, &steps());
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!((found[0].step, found[0].kind), (Some(1), "pixels"));
        assert!(
            found[0].what.starts_with("1 region of the screen differs"),
            "{found:?}"
        );
        assert_eq!(found[0].regions.len(), 1);
    }

    /// Seen on the API 37 emulator: its screenshots come out of a video encoder, which draws one still text a little
    /// heavier or lighter from run to run.
    #[test]
    fn a_faint_wobble_within_a_build_does_not_hide_a_strong_change_at_the_same_spot() {
        let shot = |shade: u8| Look {
            step: 1,
            png: shaded(Some(((8, 100), shade))),
            ..Look::default()
        };
        let runs = |a, b| [run_of(vec![shot(a)], 1), run_of(vec![shot(b)], 1)];
        let found = differences(&runs(255, 240), &runs(0, 0), &steps());
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].kind, "pixels");
        let moving = differences(&runs(255, 128), &runs(0, 0), &steps());
        assert_eq!(lines(&moving), vec![]);
        let faint = differences(&runs(255, 240), &runs(228, 215), &steps());
        assert_eq!(lines(&faint), vec![]);
    }

    #[test]
    fn a_ui_thread_held_up_longer_on_the_devices_clock_is_the_slowdown_that_is_told() {
        let run = |stall, settle| {
            let mut seen = look(1, settle, "Pay", "1");
            seen.stall_ms = Some(stall);
            run_of(vec![seen], 1)
        };
        let old = [run(16, 900), run(12, 1400), run(20, 700)];
        let new = [run(150, 1100), run(148, 600), run(151, 1300)];
        assert_eq!(
            lines(&differences(&old, &new, &steps())),
            vec![(
                Some(1),
                "slower",
                "the UI thread was held up 16 → 150 ms (median of 3)"
            )]
        );
        assert_eq!(lines(&differences(&new, &new, &steps())), vec![]);
        assert_eq!(lines(&differences(&new, &old, &steps())), vec![]);
    }

    #[test]
    fn one_run_that_saw_no_hold_up_does_not_hide_one_the_old_build_never_had() {
        let runs = |stalls: [u32; 3]| {
            stalls.map(|stall| {
                let mut seen = look(1, 900, "Pay", "1");
                seen.stall_ms = Some(stall);
                run_of(vec![seen], 1)
            })
        };
        // Measured on an API 37 emulator, the old build and the one with 150 ms planted.
        assert_eq!(
            lines(&differences(
                &runs([61, 10, 4]),
                &runs([3, 147, 149]),
                &steps()
            )),
            vec![(
                Some(1),
                "slower",
                "the UI thread was held up 10 → 147 ms (median of 3)"
            )]
        );
        let two_blind = differences(&runs([16, 10, 4]), &runs([3, 3, 150]), &steps());
        assert_eq!(lines(&two_blind), vec![]);
        // A step that already holds the thread, as a launch does, is judged on every run.
        let busy = differences(&runs([520, 300, 310]), &runs([200, 640, 650]), &steps());
        assert_eq!(lines(&busy), vec![]);
    }

    #[test]
    fn the_markdown_report_keeps_the_apps_words_inside_code_blocks() {
        let found = [
            Difference {
                step: Some(2),
                kind: "text",
                what: "text \"a\" now reads \"```` @octocat ![x](http://t)\"".into(),
                regions: Vec::new(),
            },
            Difference {
                step: None,
                kind: "memory",
                what: "memory at the end 200 → 260 MB".into(),
                regions: Vec::new(),
            },
        ];
        let said = markdown(
            &["2 differences".into(), "old 1, new 2".into()],
            &["launch dev.x".into(), "tap \"@here\"".into()],
            &found,
            &[(1, "a note".into())],
            &["one run of each".into()],
            &[2],
        );
        assert_eq!(
            said,
            "**diff-builds: 2 differences**\n\n```text\nold 1, new 2\n```\n\n#### Step 1\n\n```text\nlaunch dev.x\nnote: a note\n```\n\n#### Step 2\n\n![step 2: old build left, new build right](step-2.png)\n\n`````text\ntap \"@here\"\ntext \"a\" now reads \"```` @octocat ![x](http://t)\"\n`````\n\n#### Not of one step\n\n```text\nmemory at the end 200 → 260 MB\none run of each\n```\n"
        );
    }

    #[test]
    fn a_time_seen_from_outside_is_noted_not_counted_where_the_devices_clock_read_the_step() {
        let run = |stall, drawn| {
            let mut seen = look(1, 900, "Pay", "1");
            seen.stall_ms = Some(stall);
            seen.drawn_ms = Some(drawn);
            run_of(vec![seen], 1)
        };
        let old = [run(16, 1860), run(12, 1872), run(20, 1880)];
        let new = [run(17, 2225), run(13, 2230), run(21, 2236)];
        assert_eq!(lines(&differences(&old, &new, &steps())), vec![]);
        assert_eq!(
            notes(&old, &new, &steps()),
            vec![(
                1,
                "seen from outside the emulator it last drew 1872 → 2230 ms after the action, but its UI thread was not held up longer: not counted".to_string()
            )]
        );
        assert_eq!(notes(&new, &new, &steps()), vec![]);
    }

    /// A picture of another screen: the upper half dark.
    fn another() -> Vec<u8> {
        let (w, h) = (160u32, 320u32);
        let mut rgb = vec![255u8; (w * h * 3) as usize];
        rgb[..(w * h / 2 * 3) as usize].fill(40);
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, w, h);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .and_then(|mut writer| writer.write_image_data(&rgb))
            .unwrap();
        out
    }

    #[test]
    fn a_run_whose_picture_shows_another_screen_is_named_and_the_others_are_still_compared() {
        let runs = |pictures: Vec<Vec<u8>>| -> Vec<Run> {
            pictures
                .into_iter()
                .map(|png| {
                    let look = Look {
                        step: 1,
                        png,
                        ..Look::default()
                    };
                    run_of(vec![look], 1)
                })
                .collect()
        };
        let (clean, changed) = (png(None), png(Some((8, 100))));
        let old = runs(vec![clean.clone(); 3]);
        for odd in 0..3 {
            let mut pictures = vec![changed.clone(); 3];
            pictures[odd] = another();
            let new = runs(pictures);
            let found = differences(&old, &new, &steps());
            assert_eq!(
                lines(&found),
                vec![(
                    Some(1),
                    "pixels",
                    "1 region of the screen differs (5.0% of it)"
                )],
                "run {odd}"
            );
            let said = format!(
                "run {} of the new build showed another screen than its other runs: its picture is left out of the pixel comparison",
                odd + 1
            );
            assert_eq!(notes(&old, &new, &steps()), vec![(1, said)]);
        }
        let two = runs(vec![changed.clone(), another()]);
        assert_eq!(
            notes(&runs(vec![clean.clone(); 2]), &two, &steps()),
            vec![(
                1,
                "the runs of the new build showed different screens: pixels are not counted where they differ".to_string()
            )]
        );
        assert_eq!(notes(&old, &runs(vec![changed; 3]), &steps()), vec![]);
    }

    /// Seen on the API 37 emulator: the gesture bar at the bottom had not drawn yet in some screenshots after a
    /// launch, and two identical builds differed in "1 region".
    #[test]
    fn a_bar_the_system_draws_at_the_bottom_with_no_element_in_it_is_not_a_difference() {
        let shot = |dark, items: Vec<Item>| Look {
            step: 1,
            png: png(dark),
            items,
            ..Look::default()
        };
        let run = |look| [run_of(vec![look], 1)];
        let old = run(shot(None, vec![]));
        let new = run(shot(Some((8, 288)), vec![]));
        assert_eq!(lines(&differences(&old, &new, &steps())), vec![]);
        let tab = || vec![item("Home", 280.0)];
        let old = run(shot(None, tab()));
        let new = run(shot(Some((8, 288)), tab()));
        let found = differences(&old, &new, &steps());
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].kind, "pixels");
    }

    #[test]
    fn a_new_audit_finding_a_crash_and_a_flow_that_stops_are_differences() {
        let plain = look(1, 300, "Pay", "1");
        let mut small = plain.clone();
        small.findings = vec!["button \"x\": 20x20pt, under 48x48pt".into()];
        let mut fallen = small.clone();
        fallen.crashed = Some("exited on SIGTRAP".into());
        let old = [run_of(vec![plain.clone()], 1)];
        let mut stopped = run_of(vec![fallen], 1);
        stopped.stopped = Some("step 2 of 2: no element matches \"Load\"".into());
        assert_eq!(
            lines(&differences(&old, &[stopped], &steps())),
            vec![
                (
                    Some(1),
                    "a11y",
                    "new finding: button \"x\": 20x20pt, under 48x48pt"
                ),
                (Some(1), "crash", "the new build crashed: exited on SIGTRAP"),
                (
                    None,
                    "flow",
                    "the flow stops on the new build only: step 2 of 2: no element matches \"Load\""
                ),
            ]
        );
    }
}
