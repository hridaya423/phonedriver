//! `assert` on the command line (decision D380): the words of each assertion, its call to the daemon and the words a
//! saved step is described in.

use std::path::Path;

use base64::Engine;
use phonedriver_core::perf::Limits;
use serde_json::{Value, json};

use crate::client::{Client, Failure};
use crate::commands::parse_target;
use crate::wire::Assertion;

pub const FORMS: &str = "`assert text TEXT`, `no-text TEXT`, `value TARGET EXPECTED`, `screen TEXT`, `pixels FILE`, `audit`, `net clean`, `net seen TEXT`, `perf LIMIT...`, `storage CHECK...`";

/// The limits `assert perf` takes.
pub const LIMITS: &str = "`jank<=5` (percent of the frames that were janky), `slow_ui<=5` (percent in which the app's UI thread ran late), `worst_ms<=32`, `mem_mb<=250`, or (iOS) `cpu<=50` (percent of one core the app's processes use) and `threads<=40`; `=` reads as `<=`";

/// The checks `assert storage` takes.
pub const CHECKS: &str =
    "`clean` (nothing changed since `storage --begin`), `max-added=N` or `no-secrets`";

/// The conditions `replay --invariant` takes.
pub const INVARIANTS: &str = "`text:TEXT`, `no-text:TEXT`, `screen:TEXT`, `audit`, `net-clean`, `perf:LIMIT[,LIMIT]` or `storage:CHECK[,CHECK]`";

fn words_of<'a>(specs: &'a [&'a str]) -> impl Iterator<Item = &'a str> {
    specs
        .iter()
        .flat_map(|s| s.split([',', ' ']))
        .filter(|s| !s.is_empty())
}

fn perf_params(specs: &[&str]) -> Result<Value, String> {
    let mut limits = Limits::default();
    let mut any = false;
    for spec in words_of(specs) {
        let bad = || format!("assert perf takes {LIMITS}, not `{spec}`");
        let (key, value) = spec
            .split_once("<=")
            .or_else(|| spec.split_once('='))
            .ok_or_else(bad)?;
        let share = || {
            value
                .trim_end_matches('%')
                .parse::<f32>()
                .ok()
                .filter(|v| v.is_finite() && *v >= 0.0)
                .ok_or_else(bad)
        };
        let count = || value.parse::<u32>().map_err(|_| bad());
        let twice = match key {
            "jank" => limits.jank.replace(share()?).is_some(),
            "slow_ui" => limits.slow_ui.replace(share()?).is_some(),
            "worst_ms" => limits.worst_ms.replace(count()?).is_some(),
            "mem_mb" => limits.mem_mb.replace(count()?).is_some(),
            "cpu" => limits
                .cpu
                .replace(value.trim_end_matches('%').parse().map_err(|_| bad())?)
                .is_some(),
            "threads" => limits.threads.replace(count()?).is_some(),
            _ => return Err(bad()),
        };
        if twice {
            return Err(format!("assert perf has two limits on `{key}`"));
        }
        any = true;
    }
    if !any {
        return Err(format!("assert perf takes at least one limit: {LIMITS}"));
    }
    serde_json::to_value(Assertion::Perf { limits }).map_err(|e| e.to_string())
}

fn storage_params(specs: &[&str]) -> Result<Value, String> {
    let (mut clean, mut max_added, mut no_secrets) = (false, None, false);
    for spec in words_of(specs) {
        let bad = || format!("assert storage takes {CHECKS}, not `{spec}`");
        match spec.split_once('=') {
            None if spec == "clean" => clean = true,
            None if spec == "no-secrets" => no_secrets = true,
            Some(("max-added", n)) => max_added = Some(n.parse::<u64>().map_err(|_| bad())?),
            _ => return Err(bad()),
        }
    }
    if !clean && max_added.is_none() && !no_secrets {
        return Err(format!("assert storage takes {CHECKS}"));
    }
    serde_json::to_value(Assertion::Storage {
        clean,
        max_added,
        no_secrets,
    })
    .map_err(|e| e.to_string())
}

/// A condition `replay --invariant` holds after every step.
#[derive(Debug, Clone)]
pub struct Invariant {
    pub spec: String,
    pub params: Value,
}

impl Invariant {
    pub fn is(&self, that: &str) -> bool {
        self.params["that"] == that
    }
}

pub fn invariant(spec: &str) -> Result<Invariant, String> {
    let (kind, rest) = spec.split_once(':').unwrap_or((spec, ""));
    let bad = || format!("`{spec}` is not an invariant: it is {INVARIANTS}");
    let params = match kind {
        "text" | "no-text" | "screen" if !rest.is_empty() => json!({"that": kind, "text": rest}),
        "audit" | "net-clean" if rest.is_empty() => json!({"that": kind}),
        "perf" => perf_params(&[rest])?,
        "storage" => storage_params(&[rest])?,
        _ => return Err(bad()),
    };
    Ok(Invariant {
        spec: spec.to_string(),
        params,
    })
}

fn local(m: String) -> Failure {
    Failure::Local(m)
}

/// The call an `assert` makes: its method and parameters.
pub fn call(
    args: &[String],
    region: Option<&str>,
    tolerance: Option<f32>,
    update: bool,
    timeout: Option<u64>,
) -> Result<(&'static str, Value), Failure> {
    let (method, mut params) = words(args, region, tolerance, update)?;
    if let Some(ms) = timeout {
        params["timeout_ms"] = json!(ms);
    }
    Ok((method, params))
}

fn words(
    args: &[String],
    region: Option<&str>,
    tolerance: Option<f32>,
    update: bool,
) -> Result<(&'static str, Value), Failure> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let one = |that: &str, what: &str| match words.as_slice() {
        [_, text] => Ok(("assert", json!({"that": that, "text": text}))),
        _ => Err(local(format!("assert {} takes {what}", words[0]))),
    };
    match words.as_slice() {
        ["text", ..] => one("text", "the text that must be on the screen"),
        ["no-text", ..] => one("no-text", "the text that must not be on the screen"),
        ["screen", ..] => one("screen", "the label that names the screen"),
        ["value", target, expected] => Ok((
            "assert",
            json!({"that": "value", "target": parse_target(target), "equals": expected}),
        )),
        ["value", ..] => Err(local(
            "assert value takes the text or @ref to read and the value it must show".into(),
        )),
        ["audit"] => Ok(("assert", json!({"that": "audit"}))),
        ["net", "clean"] => Ok(("assert", json!({"that": "net-clean"}))),
        ["net", "seen", text] => Ok(("assert", json!({"that": "net-seen", "text": text}))),
        ["net", ..] => Err(local(
            "assert net takes `clean`, or `seen TEXT` for a request whose address holds the text"
                .into(),
        )),
        ["pixels", file] => {
            let mut p = json!({"that": "pixels", "baseline": file});
            if let Some(r) = region {
                p["region"] = json!(parse_region(r)?);
            }
            if let Some(t) = tolerance {
                p["tolerance"] = json!(t);
            }
            if update {
                p["update"] = json!(true);
            }
            Ok(("assert", p))
        }
        ["pixels", ..] => Err(local(
            "assert pixels takes the baseline picture's file".into(),
        )),
        ["perf", specs @ ..] => perf_params(specs).map(|p| ("assert", p)).map_err(local),
        ["storage", specs @ ..] => storage_params(specs).map(|p| ("assert", p)).map_err(local),
        _ => Err(local(format!("assert takes {FORMS}"))),
    }
}

pub fn parse_region(r: &str) -> Result<[f32; 4], Failure> {
    let parts: Vec<f32> = r
        .split(',')
        .map(|p| p.trim().parse::<f32>())
        .collect::<Result<_, _>>()
        .map_err(|_| {
            local(format!(
                "--region is `x,y,width,height` in points, not {r:?}"
            ))
        })?;
    match parts.as_slice() {
        [x, y, w, h] if *w > 0.0 && *h > 0.0 => Ok([*x, *y, *w, *h]),
        _ => Err(local(format!(
            "--region is `x,y,width,height` in points, not {r:?}"
        ))),
    }
}

/// Reads the baseline a pixels assertion names, beside `folder` when a saved step names it, and puts it and what it
/// was taken on in the call. A file that is not there is left out, and the daemon says there is no baseline.
pub fn attach_baseline(params: &mut Value, folder: &Path) -> Result<(), Failure> {
    let Some(name) = params["baseline"].as_str().map(str::to_string) else {
        return Ok(());
    };
    if params["update"] == true {
        return Ok(());
    }
    let file = folder.join(&name);
    if let Ok(bytes) = std::fs::read(&file) {
        params["baseline_png"] = json!(base64::engine::general_purpose::STANDARD.encode(bytes));
    }
    if let Some(taken) = taken_on(&sidecar(&file)) {
        params["baseline_meta"] = taken;
    }
    Ok(())
}

/// A baseline named by a saved step stays beside the steps file: a path out of that folder is refused.
pub fn beside(name: &str) -> Result<(), String> {
    let p = Path::new(name);
    if p.is_absolute()
        || p.components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(format!(
            "the baseline {name} is outside the steps file's folder; a saved run keeps its pictures beside it or below it"
        ));
    }
    Ok(())
}

/// The file beside a baseline that says what it was taken on.
pub fn sidecar(file: &Path) -> std::path::PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(".json");
    name.into()
}

/// What a sidecar says its baseline was taken on, when it is one `--update` wrote.
pub fn taken_on(sidecar: &Path) -> Option<Value> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(sidecar).ok()?).ok()?;
    ["size", "theme", "os"]
        .iter()
        .all(|k| v[k].is_string())
        .then_some(v)
}

/// Refuses `--update` on a CI runner unless the person asked for it with `PHONEDRIVER_BASELINE_UPDATE=1`: a run that
/// keeps what the screen shows as the baseline can never fail.
pub fn refuse_update_in_ci(update: bool) -> Result<(), Failure> {
    let ci = std::env::var("CI").is_ok_and(|v| !v.is_empty() && v != "false" && v != "0");
    let allowed = std::env::var("PHONEDRIVER_BASELINE_UPDATE").is_ok_and(|v| v == "1");
    if update && ci && !allowed {
        return Err(local(
            "assert pixels --update keeps the screen as the baseline, so on a CI run (CI is set) no picture could ever differ; run it on your machine, or set PHONEDRIVER_BASELINE_UPDATE=1 to allow it here. Nothing was kept".into(),
        ));
    }
    Ok(())
}

/// Writes the picture an `--update` kept to `file`, and what it was taken on beside it.
pub fn keep(reply: &Value, file: &Path) -> Result<(), Failure> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(reply["data_b64"].as_str().unwrap_or_default())
        .map_err(|e| local(format!("the daemon sent bad image data: {e}")))?;
    if let Some(dir) = file.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)
            .map_err(|e| local(format!("cannot make {}: {e}", dir.display())))?;
    }
    std::fs::write(file, bytes)
        .map_err(|e| local(format!("cannot write {}: {e}", file.display())))?;
    if reply["baseline_meta"].is_object() {
        std::fs::write(sidecar(file), reply["baseline_meta"].to_string())
            .map_err(|e| local(format!("cannot write {}: {e}", sidecar(file).display())))?;
    }
    Ok(())
}

/// What a saved assertion does, in words.
pub fn describe(params: &Value) -> String {
    let text = params["text"].as_str().unwrap_or_default();
    match params["that"].as_str().unwrap_or_default() {
        "text" => format!("assert text \"{text}\""),
        "no-text" => format!("assert no-text \"{text}\""),
        "screen" => format!("assert screen \"{text}\""),
        "net-clean" => "assert net clean".into(),
        "perf" => {
            let limits: Limits = serde_json::from_value(params.clone()).unwrap_or_default();
            format!("assert perf {}", limits.words().join(" "))
        }
        "storage" => {
            let mut checks = Vec::new();
            if params["clean"] == true {
                checks.push("clean".to_string());
            }
            if let Some(n) = params["max_added"].as_u64() {
                checks.push(format!("max-added={n}"));
            }
            if params["no_secrets"] == true {
                checks.push("no-secrets".to_string());
            }
            format!("assert storage {}", checks.join(" "))
        }
        "net-seen" => format!("assert net seen \"{text}\""),
        "value" => format!(
            "assert value {} = \"{}\"",
            match (
                params["target"]["text"].as_str(),
                params["target"]["id"].as_str()
            ) {
                (Some(text), _) => format!("\"{text}\""),
                (None, Some(id)) => id.to_string(),
                _ => "the target".into(),
            },
            params["equals"].as_str().unwrap_or_default()
        ),
        "pixels" => format!(
            "assert pixels {}",
            params["baseline"].as_str().unwrap_or_default()
        ),
        other => format!("assert {other}"),
    }
}

/// Runs one assertion typed at the command line.
pub async fn run(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    args: &[String],
    options: (Option<&str>, Option<f32>, bool, Option<u64>),
    json: bool,
) -> Result<String, Failure> {
    let (region, tolerance, update, timeout) = options;
    refuse_update_in_ci(update)?;
    let (method, mut params) = call(args, region, tolerance, update, timeout)?;
    attach_baseline(&mut params, Path::new("."))?;
    let reply = client.call(method, with(params.clone())).await?;
    if update && let Some(file) = params["baseline"].as_str() {
        keep(&reply, Path::new(file))?;
    }
    if json {
        return Ok(json!({
            "ok": true,
            "assert": params["that"],
            "summary": reply["summary"],
        })
        .to_string());
    }
    Ok(reply["summary"].as_str().unwrap_or("asserted").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perf_and_storage_words_become_the_wire_form_and_are_described_back() {
        for (typed, said) in [
            (
                &["perf", "jank<=5", "worst_ms=32", "mem_mb<=250"][..],
                "assert perf jank<=5 worst_ms<=32 mem_mb<=250",
            ),
            (
                &["perf", "slow_ui<=2.5%,mem_mb<=9"],
                "assert perf slow_ui<=2.5 mem_mb<=9",
            ),
            (
                &["perf", "cpu<=50%", "threads=40", "mem_mb<=9"],
                "assert perf mem_mb<=9 cpu<=50 threads<=40",
            ),
            (&["storage", "clean"], "assert storage clean"),
            (
                &["storage", "max-added=2", "no-secrets"],
                "assert storage max-added=2 no-secrets",
            ),
        ] {
            let args: Vec<String> = typed.iter().map(|s| s.to_string()).collect();
            let (_, params) = call(&args, None, None, false, None).unwrap();
            assert_eq!(describe(&params), said);
            serde_json::from_value::<crate::wire::AssertParams>(params).unwrap();
        }
        for bad in [
            "perf:jank<=5,jank<=6",
            "perf:jank<=-1",
            "perf:cpu<=1.5",
            "perf:threads<=x",
            "storage:max-added=x",
            "text:",
            "audit:x",
        ] {
            assert!(invariant(bad).is_err(), "{bad}");
        }
        assert_eq!(
            invariant("no-text:Error: 500").unwrap().params["text"],
            "Error: 500"
        );
    }

    #[test]
    fn what_a_baseline_was_taken_on_goes_with_it() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.png"), b"png").unwrap();
        let taken = json!({"size": "360x800", "theme": "dark", "os": "17"});
        std::fs::write(dir.path().join("a.png.json"), taken.to_string()).unwrap();
        let mut params = json!({"that": "pixels", "baseline": "a.png"});
        attach_baseline(&mut params, dir.path()).unwrap();
        assert_eq!(params["baseline_meta"], taken);
    }
}
