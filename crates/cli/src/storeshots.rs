//! `store-shots` (decision D471 to D473): the pictures an app store asks for, taken at the marked moments of a saved
//! run, at the store sizes, in each language, with the status bar dressed, on one device or on several at once
//! (decision D1130).

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use base64::Engine;
use phonedriver_core::device::png_size;
use serde_json::{Value, json};

use crate::client::{Client, Failure};
use crate::commands::{Globals, Replay, pin_for_a_run, put_back_after_a_run};
use crate::fanout::{self, Listed, Worker};

pub struct Preset {
    pub name: &'static str,
    pub android: bool,
    pub w: u32,
    pub h: u32,
    pub density: u32,
    pub store: &'static str,
}

/// Portrait sizes from Apple's "Screenshot specifications" (developer.apple.com/help/app-store-connect/reference/app-information/screenshot-specifications,
/// read 2026-12-02) and Google Play's "Add preview assets" (support.google.com/googleplay/android-developer/answer/9866151,
/// read 2026-12-02): Apple takes the listed pixel sizes exactly; Google takes 320 to 3840 px on a side and, for tablets,
/// 16:9 between 1080 and 7680 px.
pub const PRESETS: [Preset; 8] = [
    Preset {
        name: "iphone-6.9",
        android: false,
        w: 1320,
        h: 2868,
        density: 0,
        store: "App Store, iPhone Dynamic Island (large display)",
    },
    Preset {
        name: "iphone-6.7",
        android: false,
        w: 1290,
        h: 2796,
        density: 0,
        store: "App Store, iPhone Dynamic Island (large display)",
    },
    Preset {
        name: "iphone-6.5",
        android: false,
        w: 1284,
        h: 2778,
        density: 0,
        store: "App Store, iPhone Face ID (large display)",
    },
    Preset {
        name: "iphone-6.3",
        android: false,
        w: 1206,
        h: 2622,
        density: 0,
        store: "App Store, iPhone Dynamic Island (medium display), required",
    },
    Preset {
        name: "ipad-13",
        android: false,
        w: 2064,
        h: 2752,
        density: 0,
        store: "App Store, iPad 13-inch, required for iPad apps",
    },
    Preset {
        name: "android-phone",
        android: true,
        w: 1080,
        h: 1920,
        density: 420,
        store: "Google Play, phone, 9:16",
    },
    Preset {
        name: "android-tablet-7",
        android: true,
        w: 1080,
        h: 1920,
        density: 280,
        store: "Google Play, 7-inch tablet, 9:16",
    },
    Preset {
        name: "android-tablet-10",
        android: true,
        w: 1440,
        h: 2560,
        density: 240,
        store: "Google Play, 10-inch tablet, 9:16",
    },
];

pub fn preset(name: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.name == name)
}

pub fn names() -> String {
    PRESETS
        .iter()
        .map(|p| format!("{} ({})", p.name, p.store))
        .collect::<Vec<_>>()
        .join("; ")
}

#[derive(Clone)]
pub struct Shot {
    pub name: String,
    pub locale: String,
    pub size: String,
    pub file: String,
    pub got: (u32, u32),
    pub want: (u32, u32),
}

/// A shot's name becomes a file name, so it holds no path.
pub fn shot_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() <= 40
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if ok {
        return Ok(());
    }
    Err(format!(
        "`{name}` is not a name for a shot: letters, digits, `-`, `_` and `.`, up to 40"
    ))
}

/// Where a `shot` step puts its picture while `store-shots` replays the run.
pub struct Sink {
    pub dir: PathBuf,
    pub locale: String,
    pub size: String,
    pub want: (u32, u32),
    pub taken: Mutex<Vec<Shot>>,
}

/// The `shot` step: a plain replay passes it by, `store-shots` takes the picture.
pub async fn take(
    sink: Option<&Sink>,
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    params: &Value,
) -> Result<Value, Failure> {
    let name = params["name"].as_str().unwrap_or_default().to_string();
    let Some(sink) = sink else {
        return Ok(
            json!({"summary": format!("shot \"{name}\" passed by: `store-shots` takes it")}),
        );
    };
    shot_name(&name).map_err(Failure::Local)?;
    let r = client
        .call("screenshot", with(json!({"inline": true, "pixels": true})))
        .await?;
    let bytes = r["data_b64"]
        .as_str()
        .and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok())
        .ok_or_else(|| Failure::Local(format!("shot \"{name}\": the device gave no picture")))?;
    let got = png_size(&bytes)
        .ok_or_else(|| Failure::Local(format!("shot \"{name}\": the picture is not a PNG")))?;
    let folder = sink.dir.join(&sink.size).join(&sink.locale);
    std::fs::create_dir_all(&folder)
        .and_then(|()| std::fs::write(folder.join(format!("{name}.png")), bytes))
        .map_err(|e| {
            Failure::Local(format!(
                "shot \"{name}\": cannot write {}: {e}",
                folder.display()
            ))
        })?;
    let file = format!("{}/{}/{name}.png", sink.size, sink.locale);
    sink.taken
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Shot {
            name: name.clone(),
            locale: sink.locale.clone(),
            size: sink.size.clone(),
            file: file.clone(),
            got,
            want: sink.want,
        });
    Ok(json!({"summary": format!("shot \"{name}\" -> {file} ({}x{})", got.0, got.1)}))
}

pub struct Args {
    pub file: PathBuf,
    pub sizes: Vec<String>,
    pub locales: Vec<String>,
    pub on: Vec<String>,
    pub out: Option<PathBuf>,
    pub vars: Vec<(String, String)>,
}

struct Plan {
    file: PathBuf,
    vars: Vec<(String, String)>,
    base: Vec<(String, String)>,
    out: PathBuf,
}

struct Combination {
    locale: Option<String>,
    size: &'static Preset,
    refused: Vec<Refusal>,
}

/// A device of `--on` that could not pin a combination, by its place in the list.
struct Refusal {
    device: usize,
    id: String,
    why: String,
}

impl Combination {
    fn refused_by(&self, device: usize) -> bool {
        self.refused.iter().any(|r| r.device == device)
    }

    fn locale(&self) -> &str {
        self.locale.as_deref().unwrap_or("default")
    }

    fn tag(&self) -> String {
        format!(
            "{} {}",
            self.size.name,
            self.locale.as_deref().unwrap_or("as is")
        )
    }

    fn failed(&self, device: Option<String>, why: String) -> Failed {
        Failed {
            tag: self.tag(),
            size: self.size.name,
            locale: self.locale().to_string(),
            device,
            why,
        }
    }
}

struct Failed {
    tag: String,
    size: &'static str,
    locale: String,
    device: Option<String>,
    why: String,
}

impl Failed {
    fn line(&self) -> String {
        match &self.device {
            Some(device) => format!("{} on {device}: {}", self.tag, self.why),
            None => format!("{}: {}", self.tag, self.why),
        }
    }
}

fn first_line(f: &Failure) -> String {
    f.message().lines().next().unwrap_or_default().to_string()
}

/// Pins one combination, replays the run and puts the device back: the pictures it took and what went wrong. An `Err`
/// is a combination that could not be pinned, so that nothing of it ran.
async fn shoot(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    plan: &Plan,
    job: &Combination,
) -> Result<(Vec<Shot>, Vec<String>), Failure> {
    let act = |action: Value| with(json!({"action": action, "settle": true}));
    let mut pairs: Vec<(String, String)> = plan
        .base
        .iter()
        .filter(|(k, _)| !matches!(k.as_str(), "locale" | "size" | "demo"))
        .cloned()
        .collect();
    if let Some(l) = &job.locale {
        pairs.push((
            "locale".into(),
            phonedriver_core::env::check("locale", l).map_err(Failure::Local)?,
        ));
    }
    let size = job.size;
    if size.android {
        pairs.push((
            "size".into(),
            format!("{}x{}@{}", size.w, size.h, size.density),
        ));
    }
    pairs.push(("demo".into(), "on".into()));
    pin_for_a_run(client, with, Path::new("this picture"), &pairs).await?;
    let mut run = match Replay::read(&plan.file, 1, plan.vars.clone()) {
        Ok(run) => run,
        Err(f) => {
            let _ = put_back_after_a_run(client, with).await;
            return Err(f);
        }
    };
    run.shots = Some(Sink {
        dir: plan.out.clone(),
        locale: job.locale().to_string(),
        size: size.name.to_string(),
        want: (size.w, size.h),
        taken: Mutex::new(Vec::new()),
    });
    let played = run.play(client, &act, with, true).await;
    let back = put_back_after_a_run(client, with).await;
    let taken = run
        .shots
        .take()
        .map(|s| s.taken.into_inner().unwrap_or_else(|e| e.into_inner()))
        .unwrap_or_default();
    let mut wrong = Vec::new();
    if let Err(f) = played {
        wrong.push(first_line(&f));
    }
    if let Err(why) = back {
        wrong.push(why);
    }
    Ok((taken, wrong))
}

#[derive(Default)]
struct Taken {
    shots: Vec<Shot>,
    failed: Vec<Failed>,
    passed_on: Vec<String>,
    broken: Vec<String>,
}

impl Taken {
    fn add(&mut self, other: Taken) {
        self.shots.extend(other.shots);
        self.failed.extend(other.failed);
        self.passed_on.extend(other.passed_on);
        self.broken.extend(other.broken);
    }
}

const STILL_PINNED: &str = "env is still pinned";

#[derive(Clone, Copy)]
struct Kind {
    android: bool,
    apple_pixels: Option<(u32, u32)>,
}

/// An Android emulator is given any Android size. An iPhone or iPad is the size of its model, so an Apple size goes to
/// a device that has it when one is listed.
fn takes(kinds: &[Kind], device: usize, size: &Preset) -> bool {
    let has = |k: &Kind| !k.android && k.apple_pixels == Some((size.w, size.h));
    kinds[device].android == size.android
        && (size.android || has(&kinds[device]) || !kinds.iter().any(has))
}

async fn screen_pixels(worker: &mut Worker) -> Option<(u32, u32)> {
    let with = worker.with();
    let r = worker
        .client
        .call("screenshot", with(json!({"inline": true, "pixels": true})))
        .await
        .ok()?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(r["data_b64"].as_str()?)
        .ok()?;
    png_size(&bytes)
}

type Queue = Arc<Mutex<VecDeque<Combination>>>;

struct Share {
    index: usize,
    worker: Worker,
    taken: Taken,
    given_back: Vec<Combination>,
}

async fn work(
    index: usize,
    mut worker: Worker,
    kinds: Arc<Vec<Kind>>,
    queue: Queue,
    plan: Arc<Plan>,
) -> Share {
    let with = worker.with();
    let mut taken = Taken::default();
    let mut given_back = Vec::new();
    loop {
        let next = {
            let mut queue = queue.lock().unwrap_or_else(|e| e.into_inner());
            queue
                .iter()
                .position(|job| takes(&kinds, index, job.size) && !job.refused_by(index))
                .and_then(|at| queue.remove(at))
        };
        let Some(mut job) = next else { break };
        match shoot(&mut worker.client, &with, &plan, &job).await {
            Ok((shots, wrong)) => {
                let id = &worker.device.id;
                for refusal in &job.refused {
                    taken.passed_on.push(format!(
                        "note: {} on {}: {}; another device took it",
                        job.tag(),
                        refusal.id,
                        refusal.why
                    ));
                }
                taken.shots.extend(shots);
                taken.failed.extend(
                    wrong
                        .into_iter()
                        .map(|why| job.failed(Some(id.clone()), why)),
                );
            }
            Err(f) => {
                let why = f.message().lines().collect::<Vec<_>>().join(" · ");
                if why.contains(STILL_PINNED) {
                    taken.broken.push(format!("{}: {why}", worker.device.id));
                }
                job.refused.push(Refusal {
                    device: index,
                    id: worker.device.id.clone(),
                    why,
                });
                given_back.push(job);
            }
        }
    }
    Share {
        index,
        worker,
        taken,
        given_back,
    }
}

// Observed with a phone listed first on `--on`: it failed each pin at once and took two of three combinations from the
// queue, so a combination a device cannot pin goes to another that has not tried it.
async fn spread(workers: Vec<Worker>, plan: Plan, jobs: Vec<Combination>) -> Taken {
    let mut workers: Vec<(usize, Worker)> = workers.into_iter().enumerate().collect();
    let mut kinds = Vec::new();
    for (_, worker) in &mut workers {
        let android = worker.device.local().starts_with("android:");
        let apple_pixels = match android {
            true => None,
            false => screen_pixels(worker).await,
        };
        kinds.push(Kind {
            android,
            apple_pixels,
        });
    }
    let (kinds, plan) = (Arc::new(kinds), Arc::new(plan));
    let mut taken = Taken::default();
    let mut waiting = jobs;
    loop {
        let (open, closed): (Vec<_>, Vec<_>) = waiting.into_iter().partition(|job| {
            workers
                .iter()
                .any(|(i, _)| takes(&kinds, *i, job.size) && !job.refused_by(*i))
        });
        for mut job in closed {
            job.refused.sort_by_key(|r| r.device);
            let ids: Vec<&str> = job.refused.iter().map(|r| r.id.as_str()).collect();
            let why = job.refused.first().map_or_else(
                || "no device was left to take it".to_string(),
                |r| r.why.clone(),
            );
            let device = (!ids.is_empty()).then(|| ids.join(", "));
            taken.failed.push(job.failed(device, why));
        }
        if open.is_empty() {
            break;
        }
        let queue: Queue = Arc::new(Mutex::new(open.into()));
        let mut set = tokio::task::JoinSet::new();
        for (index, worker) in workers.drain(..) {
            set.spawn(work(
                index,
                worker,
                kinds.clone(),
                queue.clone(),
                plan.clone(),
            ));
        }
        waiting = Vec::new();
        while let Some(joined) = set.join_next().await {
            match joined {
                Ok(share) => {
                    taken.add(share.taken);
                    waiting.extend(share.given_back);
                    workers.push((share.index, share.worker));
                }
                Err(e) => taken.broken.push(format!("a device's run stopped: {e}")),
            }
        }
        waiting.extend(queue.lock().unwrap_or_else(|e| e.into_inner()).drain(..));
        workers.sort_by_key(|(i, _)| *i);
    }
    for (_, mut worker) in workers {
        worker.release().await;
    }
    taken
}

pub async fn run(client: &mut Client, g: &Globals, args: Args) -> Result<String, Failure> {
    let several = args.on.len() > 1;
    let one = args.on.first().or(g.device.as_ref()).cloned();
    let with = |mut p: Value| {
        if let Some(d) = &one {
            p["device"] = json!(d);
        }
        p
    };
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
    let android = |d: &Listed| d.local().starts_with("android:");
    let mut sizes: Vec<&'static Preset> = Vec::new();
    for name in &args.sizes {
        let p = preset(name).ok_or_else(|| {
            Failure::Local(format!(
                "`{name}` is not a store size; the sizes are {}",
                names()
            ))
        })?;
        if !devices.iter().any(|d| android(d) == p.android) {
            return Err(Failure::Local(format!(
                "{name} is {} size and {}: {}",
                if p.android {
                    "a Google Play"
                } else {
                    "an App Store"
                },
                match (several, p.android) {
                    (false, true) => "this device is an iPhone or iPad",
                    (false, false) => "this device is an Android device",
                    (true, true) => "no device of `--on` is an Android device",
                    (true, false) => "no device of `--on` is an iPhone or iPad",
                },
                if p.android {
                    "a Simulator or phone has the size of its model: run on the model the size is for"
                } else {
                    "an Android emulator takes `android-phone`, `android-tablet-7` and `android-tablet-10`"
                }
            )));
        }
        if !sizes.iter().any(|s| s.name == p.name) {
            sizes.push(p);
        }
    }
    if sizes.is_empty() && devices.iter().all(android) {
        sizes = ["android-phone", "android-tablet-10"]
            .iter()
            .filter_map(|n| preset(n))
            .collect();
    }
    if sizes.is_empty() {
        return Err(Failure::Local(format!(
            "store-shots needs `--sizes` for an iPhone or iPad: a device is the size of its model, so name the size this one is ({})",
            names()
        )));
    }
    if let Some(idle) = devices
        .iter()
        .find(|d| !sizes.iter().any(|s| s.android == android(d)))
    {
        return Err(Failure::Local(format!(
            "{} takes none of the sizes: take it off `--on`, or name a size for it in `--sizes` ({})",
            idle.id,
            names()
        )));
    }
    let mut locales: Vec<Option<String>> = Vec::new();
    for l in &args.locales {
        phonedriver_core::env::check("locale", l).map_err(Failure::Local)?;
        if !locales.iter().any(|seen| seen.as_deref() == Some(l)) {
            locales.push(Some(l.clone()));
        }
    }
    if locales.is_empty() {
        locales.push(None);
    }
    if !Replay::read(&args.file, 1, args.vars.clone())?
        .steps
        .iter()
        .any(|s| s["method"] == "shot")
    {
        return Err(Failure::Local(format!(
            "{} has no `shot` step, so there is no picture to take: mark each moment with `phonedriver store-shots mark <name>` before `save`",
            args.file.display()
        )));
    }
    let base = crate::envfile::chosen(&args.file, None, false)
        .map_err(Failure::Local)?
        .map(|(_, pairs)| pairs)
        .unwrap_or_default();
    let out = args.out.clone().unwrap_or_else(|| {
        PathBuf::from(format!(
            "store-shots-{}",
            args.file
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("run")
        ))
    });
    std::fs::create_dir_all(&out)
        .map_err(|e| Failure::Local(format!("cannot create {}: {e}", out.display())))?;
    let jobs: Vec<Combination> = locales
        .iter()
        .flat_map(|locale| {
            sizes.iter().map(|size| Combination {
                locale: locale.clone(),
                size,
                refused: Vec::new(),
            })
        })
        .collect();
    let plan = Plan {
        file: args.file.clone(),
        vars: args.vars.clone(),
        base,
        out: out.clone(),
    };
    let mut taken = if several {
        let workers = fanout::open(client, &devices).await?;
        spread(workers, plan, jobs).await
    } else {
        let mut taken = Taken::default();
        for job in jobs {
            let (shots, wrong) = shoot(client, &with, &plan, &job).await?;
            taken.shots.extend(shots);
            taken
                .failed
                .extend(wrong.into_iter().map(|why| job.failed(None, why)));
        }
        taken
    };
    taken
        .shots
        .sort_by(|a, b| (&a.size, &a.locale, &a.name).cmp(&(&b.size, &b.locale, &b.name)));
    taken
        .failed
        .sort_by(|a, b| (a.size, &a.locale, &a.device).cmp(&(b.size, &b.locale, &b.device)));
    taken.passed_on.sort();
    taken.broken.sort();
    said(g, &args.file, &out, &devices, &taken)
}

fn said(
    g: &Globals,
    file: &Path,
    out: &Path,
    devices: &[Listed],
    taken: &Taken,
) -> Result<String, Failure> {
    let shots = &taken.shots;
    let right = shots.iter().filter(|s| s.got == s.want).count();
    let mut manifest = json!({
        "run": file.display().to_string(),
        "shots": shots.iter().map(|s| json!({
            "name": s.name, "locale": s.locale, "size": s.size, "file": s.file,
            "width": s.got.0, "height": s.got.1, "expected": [s.want.0, s.want.1],
            "exact": s.got == s.want,
        })).collect::<Vec<_>>(),
    });
    match devices {
        [only] => manifest["device"] = json!(only.id),
        _ => manifest["devices"] = json!(devices.iter().map(|d| &d.id).collect::<Vec<_>>()),
    }
    if !taken.failed.is_empty() {
        manifest["failures"] = taken
            .failed
            .iter()
            .map(|f| json!({"size": f.size, "locale": f.locale, "device": f.device, "why": f.why}))
            .collect();
    }
    std::fs::write(
        out.join("manifest.json"),
        serde_json::to_string_pretty(&manifest).unwrap_or_default(),
    )
    .map_err(|e| Failure::Local(format!("cannot write the manifest: {e}")))?;
    let wrong: Vec<String> = taken
        .failed
        .iter()
        .map(Failed::line)
        .chain(taken.broken.iter().cloned())
        .collect();
    if g.json {
        return answer(manifest.to_string(), &wrong);
    }
    let mut lines = vec![format!(
        "store-shots {} · {} in {}/ · {right} at the store size{}{} · manifest.json",
        file.display(),
        phonedriver_core::render::plural(shots.len() as u64, "picture"),
        out.display(),
        if right == shots.len() {
            String::new()
        } else {
            format!(", {} not", shots.len() - right)
        },
        match devices.len() {
            1 => String::new(),
            n => format!(" · on {n} devices"),
        }
    )];
    for s in shots.iter().filter(|s| s.got != s.want) {
        lines.push(format!(
            "not the size: {} is {}x{}, {} takes {}x{}",
            s.file, s.got.0, s.got.1, s.size, s.want.0, s.want.1
        ));
    }
    lines.extend(wrong.iter().cloned());
    lines.extend(taken.passed_on.iter().cloned());
    answer(lines.join("\n"), &wrong)
}

fn answer(said: String, failures: &[String]) -> Result<String, Failure> {
    if failures.is_empty() {
        Ok(said)
    } else {
        Err(Failure::Report(said))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_png_header_gives_its_size() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend(1320u32.to_be_bytes());
        png.extend(2868u32.to_be_bytes());
        assert_eq!(png_size(&png), Some((1320, 2868)));
        assert_eq!(png_size(b"not a png at all, not at all"), None);
    }

    #[test]
    fn every_store_size_has_a_name_and_the_android_ones_a_density() {
        assert_eq!(preset("iphone-6.9").map(|p| (p.w, p.h)), Some((1320, 2868)));
        assert_eq!(preset("ipad-13").map(|p| (p.w, p.h)), Some((2064, 2752)));
        assert!(
            PRESETS
                .iter()
                .filter(|p| p.android)
                .all(|p| p.density > 0 && p.w * 16 == p.h * 9)
        );
        assert!(preset("iphone-9").is_none());
    }
}
